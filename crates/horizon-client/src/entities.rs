//! Non-player entities simulated on the client world. Dropped items follow
//! `ItemEntity.tick`: gravity 0.04, 0.98F drag (block friction on the ground),
//! a ground bounce of -0.5, slime landing restitution (0.8, including a moving
//! piston that is carrying slime), water buoyancy, pickup delay, 6000-tick despawn,
//! `HoneyBlock.entityInside` when falling against a honey block's side, and
//! `BubbleColumnBlock.entityInside` (lift / drag, including the surface jump).
use crate::entity_rules::EntityRules;
use crate::{
    blocks::{BlockFacts, Fluid},
    collisions::SceneCollisions,
    items::ItemStack,
    motion::block_friction,
    world::World,
};
use horizon_core::jmath::Floor;
use horizon_core::{
    geometry::{Aabb, Direction, Vec3, VoxelShape, border::BorderGeometry},
    position::{BlockPos, SectionPos},
    random::{EntityRandom, RandomSource},
};
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    level::portal_travel::{BorderBounds, find_free_position},
    movement_properties::BoundMovementProperties,
};
use std::sync::atomic::{AtomicU64, Ordering};

/// Gravity applied each tick when the item is not in a fluid (`ItemEntity.tick`).
const ITEM_GRAVITY: f64 = 0.04;
/// Non-living slime `bounceRestitution` factor (`0.8f`) from
/// `Entity.restituteMovementAfterCollisions`.
const ITEM_SLIME_BOUNCE: f32 = 0.8;

/// `Entity.restituteMovementAfterCollisions` for the vertical axis of a
/// non-living entity: `current_y` is its velocity before the move, `moved_y`
/// how far the move got. Landing on slime (`below`) bounces by the block's
/// restitution `1.0f * 0.8f`, with the gravity and air drag the part of the tick
/// after the hit would have added back; any other collision zeroes Y.
pub fn vertical_collision_velocity(
    current_y: f64,
    moved_y: f64,
    gravity: f64,
    below: bool,
    slime: bool,
) -> f64 {
    let block = if slime { 1.0 } else { 0.0 };
    vertical_bounce_velocity(current_y, moved_y, gravity, below, block)
}

/// [`vertical_collision_velocity`] for any block: `block` is the restitution of the block
/// landed on (`getBlockBounciness`: slime's 1.0, a bed's), which a non-living entity gets 0.8
/// of. 0 (or a hit from below) zeroes Y.
pub fn vertical_bounce_velocity(
    current_y: f64,
    moved_y: f64,
    gravity: f64,
    below: bool,
    block: f32,
) -> f64 {
    if !(below && block > 0.0 && -current_y > gravity) {
        return 0.0;
    }
    let restitution = f64::from(block * ITEM_SLIME_BOUNCE);
    let portion = moved_y / current_y;
    let drag = 1.0 + portion * (f64::from(0.98_f32) - 1.0);
    (portion * gravity - current_y) * drag * restitution
}

/// `Entity.move`: the position only changes when the collided step is longer
/// than `sqrt(1e-7)` or nothing was cut off; a tiny step against a wall or floor
/// is dropped (its collision effects still run).
pub fn move_applies(wanted: Vec3, moved: Vec3) -> bool {
    let moved_sq = moved.length_squared();
    moved_sq > 1.0e-7 || wanted.length_squared() - moved_sq < 1.0e-7
}

/// `Entity.checkSupportingBlock` for a nonliving body. The caller has applied
/// the move already, so the retry backs up only the resolved horizontal step.
/// No movement argument is `setOnGround` (e.g. /tp), not a zero-vector move.
pub fn check_body_support(
    scene: &mut SceneCollisions,
    position: Vec3,
    bounds: Aabb,
    on_ground: bool,
    movement: Option<Vec3>,
    context: Option<horizon_world::collision_context::CollisionContext<'_>>,
    support: &mut horizon_world::ground_support::GroundState,
) {
    let context =
        context.unwrap_or_else(|| SceneCollisions::subject_context(scene.subject, position.y));
    let _ = support.check_support(on_ground, bounds, movement, |foot| {
        horizon_world::ground_support::find_supporting_block(
            scene, context, position, foot, 1_000_000,
        )
    });
}

/// `Entity.getOnPos` for items, orbs and TNT. A live level provides its
/// bound fence and wall tags; isolated ticks without a registry have no tags.
pub fn body_on_pos(
    world: &World,
    facts: &BlockFacts,
    blocks: Option<&BoundMovementProperties>,
    position: Vec3,
    support: Option<BlockPos>,
    offset: f32,
) -> BlockPos {
    if let Some(blocks) = blocks {
        return crate::motion::block_support_at(world, blocks, position, support, offset);
    }
    let y = (position.y - f64::from(offset)).floor_i32();
    let Some(p) = support else {
        return BlockPos::new(position.x.floor_i32(), y, position.z.floor_i32());
    };
    if y == p.y {
        return p;
    }
    let state = facts.get(world.block(p.x, p.y, p.z));
    if state.has_class("FenceGateBlock") {
        p
    } else {
        BlockPos::new(p.x, y, p.z)
    }
}

/// `SlimeBlock.stepOn`: a slow walk or slide on slime drags the horizontal
/// speed (`0.4 + |dy| * 0.2`); a fast vertical speed leaves it alone.
pub fn slime_step_on_scale(velocity_y: f64) -> Option<f64> {
    let abs_delta_y = velocity_y.abs();
    (abs_delta_y < 0.1).then_some(0.4 + abs_delta_y * 0.2)
}

fn slime_support_name(block: &str, moving_moved: Option<&str>) -> bool {
    block == "minecraft:slime_block" || moving_moved == Some("minecraft:slime_block")
}

/// A piston-moved slime is `moving_piston` with `movedState = slime`.
fn slime_at(world: &World, facts: &BlockFacts, position: BlockPos) -> bool {
    let block = &*facts
        .get(world.block(position.x, position.y, position.z))
        .name;
    let moving_moved = world
        .moving_pistons
        .iter()
        .find(|(pos, _)| *pos == [position.x, position.y, position.z])
        .map(|(_, piston)| &*facts.get(piston.moved_state).name);
    slime_support_name(block, moving_moved)
}

pub mod body_blocks;
mod fluids;
mod item_damage;
pub use item_damage::ItemHits;
mod item_environment;
pub use item_environment::ItemSurroundings;
mod item_fall;
mod item_fire;
mod item_merge;
mod item_move;
mod item_no_physics;
pub mod nameplate;
mod obstacles;
mod stand_blocks;
pub use fluids::{
    fall_reset_hit, fluid_flow, update_entity_fluids, update_entity_fluids_with_budget,
    update_entity_water, water_clip,
};
pub use item_merge::{ItemCells, merge_with_neighbours, merge_with_neighbours_if};
pub use obstacles::ObstacleGrid;

mod armor_stand;
mod experience_orb;
mod hanging;
mod item_entity;
mod lava_cauldron;

#[cfg(test)]
use experience_orb::orb_inside_blocks;
pub use experience_orb::{ORB_QUAD, ORB_QUAD_SCALE};
pub use hanging::dye_index;
use item_entity::ItemWater;
#[cfg(test)]
pub(crate) use lava_cauldron::lava_cauldron_contacts;
pub use lava_cauldron::{swept_lava_cauldrons, touches_lava_cauldron};

#[cfg(test)]
mod drop_motion_tests;

/// `LivingEntity.createItemStackToDrop`'s motion for a stack thrown by an
/// entity facing `yaw` and `pitch` (degrees), from that entity's random:
/// `randomly` scatters it in any direction (a death's drops), else it goes
/// along the view (the drop key).
pub fn drop_motion(
    r: &mut impl horizon_core::random::RandomSource,
    yaw: f32,
    pitch: f32,
    randomly: bool,
) -> [f64; 3] {
    use horizon_core::{
        geometry::trig::{DEG_TO_RAD, cos, sin},
        jmath,
    };
    let tau = std::f32::consts::TAU;
    if randomly {
        let pow = r.next_float() * 0.5;
        let dir = f64::from(r.next_float() * tau);
        return [
            f64::from(-sin(dir) * pow),
            f64::from(0.2f32),
            f64::from(cos(dir) * pow),
        ];
    }
    let (x, y) = (f64::from(pitch * DEG_TO_RAD), f64::from(yaw * DEG_TO_RAD));
    let (sin_x, cos_x, sin_y, cos_y) = (sin(x), cos(x), sin(y), cos(y));
    let dir = f64::from(r.next_float() * tau);
    let pow = f64::from(0.02 * r.next_float());
    [
        f64::from(-sin_y * cos_x * 0.3) + jmath::cos(dir) * pow,
        f64::from(-sin_x * 0.3 + 0.1 + (r.next_float() - r.next_float()) * 0.1),
        f64::from(cos_y * cos_x * 0.3) + jmath::sin(dir) * pow,
    ]
}

#[derive(Clone, Debug)]
pub struct ItemEntity {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list ([`crate::join_seq`]); set by the list, not by the spawn site.
    pub join: crate::join_seq::JoinSeq,
    /// Order of entry into the current entity section, as for an orb: a hopper or a
    /// hopper minecart takes the items it meets in sections' order, then this. Zero
    /// before joining the level.
    pub section_order: u64,
    pub health: i32,
    /// A hit emptied the health, so `ItemEntity.hurtServer` discarded the item.
    /// One loaded with a `Health` of 0 is alive until then.
    pub destroyed: bool,
    pub fire_ticks: i32,
    pub id: u32,
    pub stack: ItemStack,
    pub thrower: Option<[i32; 4]>,
    /// `ItemEntity.target`: the only player who may pick the item up.
    pub target: Option<[i32; 4]>,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.fallDistance`: grown by each move down outside water, handed to the block's
    /// `fallOn` on landing ([`ItemStep::landed`]), then reset.
    pub fall_distance: f64,
    pub age: i32,
    /// Signed NBT counter; widened to retain the legacy internal u32::MAX sentinel.
    pub pickup_delay: i64,
    pub bob_offset: f32,
    /// `Entity.tickCount`: ticks since the item entered the level, which
    /// paces `ItemEntity.mergeWithNeighbours`.
    pub ticks: u32,
    /// `Entity.needsSync` / `syncPosition`: immediate `ServerEntity.sendChanges`
    /// after a bounce or velocity jump (`> 0.1` in `ItemEntity.tick`).
    pub needs_sync: bool,
    /// `Entity.stuckSpeedMultiplier`: set after a move by the cobweb or powder snow
    /// the item is in, scales (and stops) the next one.
    pub stuck: Vec3,
    /// `Entity.wasTouchingWater`: the last fluid push. Entering water after
    /// the first tick is what splashes.
    pub was_touching_water: bool,
    /// `Entity.noGravity` (`NoGravity` in its save): `applyGravity` does nothing.
    pub no_gravity: bool,
    /// `Entity.verticalCollision`: the last move was stopped vertically.
    /// `ServerEntity.isFullPrecisionEncodingRequired` reads it for items, whose
    /// resting position is exact while a 1/4096 delta is not.
    pub vertical_collision: bool,
    /// `Entity.horizontalCollision`: the last move was stopped on x or z.
    pub horizontal_collision: bool,
    /// `Entity.random`, after the constructor's draws: `moveTowardsClosestSpace`
    /// takes an item's escape speed from it.
    pub random: horizon_core::random::EntityRandom,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
    /// `Entity.finalMovementsThisTick`: the last move, whose blocks reach the item again in each
    /// tick it rests (`applyEffectsFromBlocksForLastMovements`). None before its first move.
    pub last_move: Option<horizon_world::entity_move::MovementRecord>,
}
/// What `Entity.doWaterSplashEffect` asks the level to do for a dropped item.
/// Particles are drawn on the client (`Level.addParticle` is empty on the
/// server). The sound is `Entity.playSound`, which the server broadcasts;
/// `ClientLevel.playSeededSound` ignores it when the except entity is null.
#[derive(Clone, Copy, Debug)]
pub enum ItemSplash {
    Sound {
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    },
    Particle {
        bubble: bool,
        at: [f64; 3],
        velocity: [f64; 3],
    },
}
/// `Entity.doWaterSplashEffect` of an entity with no rider, `width` wide, at
/// `position` moving at `velocity` (a dropped item, a firework rocket).
pub fn water_splash_effect(
    position: Vec3,
    velocity: Vec3,
    width: f32,
    random: &mut horizon_core::random::LegacyRandom,
    splash: &mut impl FnMut(ItemSplash),
) {
    let mut water = ItemWater {
        position,
        velocity,
        width,
        random,
        splash,
    };
    let _ = horizon_world::water_splash::water_splash(&mut water, 1_000_000, None);
}

/// Environment results needed by the entity owner, including lethal lava damage.
#[derive(Debug)]
pub struct ItemEnvironmentTick {
    pub alive: bool,
    /// The `Entity.lavaHurt` hits the item took, and whether the last of them destroyed it.
    pub lava_hits: u32,
    pub lava_killed: bool,
    /// The powder snow and the filled cauldrons that put the burning item out, each to melt or
    /// to lose a level for it (`runBefore(EXTINGUISH)`).
    pub put_out_by: Vec<BlockPos>,
    /// The `entity_damage` events its block hits post at its own position
    /// (`ItemEntity.hurtServer`).
    pub damage_events: u32,
    /// `Entity.applyEffectsFromBlocks` put the burning item out: a block or rain
    /// cleared its fire after it had burned, so the hiss plays.
    pub extinguished: bool,
    /// `ItemStack.onDestroyed` of the damage that emptied the health: the
    /// stacks the destroyed item left, which `ItemUtils.onContainerDestroyed`
    /// adds to the level where it lay.
    pub spilled: Vec<ItemStack>,
}

impl crate::entity_rules::EntityRules for ItemEntity {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `ItemEntity.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}
impl crate::entity_rules::EntityRules for ExperienceOrb {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `ExperienceOrb.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.03
    }
}
impl crate::entity_rules::EntityRules for ArmorStand {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `LivingEntity.getDefaultGravity`: `getAttributeValue(Attributes.GRAVITY)`,
    /// the built map's computed gravity (base 0.08 with its modifiers), 0.08
    /// while no map holds one.
    fn get_default_gravity(&self) -> f64 {
        self.attribute_or("minecraft:gravity", 0.08)
    }
    /// The code's reading of `Entity.isPushedByFluid` for a marker stand: it
    /// takes no fluid push and is never in water.
    fn is_pushed_by_fluid(&self) -> bool {
        !self.marker
    }
}

#[cfg(test)]
mod armor_stand_gravity_tests;

/// What an item's tick carries from [`ItemEntity::tick_move`] to
/// [`ItemEntity::tick_settle`], across the game's bubble-column push.
#[derive(Clone, Copy)]
pub struct ItemStep {
    old_velocity: Vec3,
    landed: Option<(BlockPos, f64)>,
    /// The displacement requested by `Entity.move`, when the item tried to move.
    movement: Option<Vec3>,
    pub vertical_contact: Option<BlockPos>,
    /// `Entity.move` with physics: where it started, what it moved, and
    /// whether the move was applied. `None` while idle or without physics.
    pub fall_move: Option<(Vec3, Vec3, bool)>,
    prior_fall: f64,
    /// The movement touched water before the final immersion sample.
    touched_water: bool,
}

static NEXT_ITEM_SECTION_ORDER: AtomicU64 = AtomicU64::new(1);

/// ExperienceOrb: gravity 0.03, homing towards the player within 8 blocks.
#[derive(Clone, Debug)]
pub struct ExperienceOrb {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list ([`crate::join_seq`]); set by the list, not by the spawn site.
    pub join: crate::join_seq::JoinSeq,
    /// Order of entry into the current section. Zero before joining the level.
    pub section_order: u64,
    /// The entity id servers track it by.
    pub id: u32,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    /// `ExperienceOrb.DATA_VALUE`: an int that a save or command can leave at
    /// 0 or below, which a pickup turns into no experience.
    pub value: i32,
    /// `ExperienceOrb.age`: a negative saved age extends the time until 6000.
    pub age: i32,
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `ExperienceOrb.count`: orbs merged into this one; each pickup gives
    /// `value` once and takes one off.
    pub count: u32,
    /// `Entity.tickCount`, which paces `ExperienceOrb.scanForMerges`.
    pub ticks: u32,
    /// `ExperienceOrb.health`: damage wears it down from 5 (`hurtServer`).
    pub health: i32,
    /// `Entity.airSupply`: loaded and saved as is; an orb never breathes.
    pub air: i32,
    /// `Entity.noGravity`: `ExperienceOrb.tick`'s `applyGravity` does nothing.
    pub no_gravity: bool,
    /// `ExperienceOrb.followingPlayer`: the followed player's entity id, kept
    /// until they are gone or further than 8 blocks. Never saved.
    pub following: Option<u32>,
    /// `Entity.firstTick`: true until its first tick has run. A client orb's
    /// first tick only clears it (`ExperienceOrb.tick`'s client prologue);
    /// the server ticks a fresh orb in full.
    pub first_tick: bool,
    /// `Entity.remainingFireTicks`: saved as `Fire`, burnt down by
    /// `Entity.baseTick`, which hurts the orb once every 20 ticks.
    pub fire_ticks: i32,
    /// `Entity.fallDistance` (`fall_distance` in its save).
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: set after a move by the cobweb or powder snow
    /// the orb is in, scales (and stops) the next one.
    pub stuck: Vec3,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
/// An orb's move and fluid sample for the `applyEffectsFromBlocks` fall check.
#[derive(Clone, Copy, Debug)]
pub struct OrbMove {
    /// A canceled Entity.move has no checkFallDamage, even on a grounded orb.
    pub skipped: bool,
    pub from: Vec3,
    /// `Entity.Movement.axisDependentOriginalMovement` determines the order
    /// of the horizontal legs, even when a collision shortened one of them.
    pub original: Option<Vec3>,
    /// `EntityFluidInteraction` at the start of the tick.
    pub in_water: bool,
    pub in_lava: bool,
    /// A bubble column, cobweb or powder snow the orb is inside reset its fall before
    /// the drop (`Entity.onInsideBubbleColumn`, `Entity.makeStuckInBlock`).
    pub reset_fall: bool,
    /// A lava cauldron or a fire block queued `CLEAR_FREEZE`.
    pub clear_freeze: bool,
    /// `Entity.isOnFire` before the block effects, which the extinguish sound compares.
    pub was_on_fire: bool,
}

/// `Entity.moveTowardsClosestSpace` from the middle of an entity's box
/// (`bounds`, its feet at `position`): the velocity pushed towards the
/// nearest side of its block (north, south, west, east or up) without a full
/// collision cube, at `speed` (`nextFloat() * 0.2 + 0.1`). Items and
/// experience orbs share it.
fn towards_closest_space(
    position: Vec3,
    bounds: Aabb,
    velocity: Vec3,
    world: &World,
    facts: &BlockFacts,
    speed: f32,
) -> Vec3 {
    let at = Vec3::new(
        position.x,
        (bounds.min_position().y + bounds.max_position().y) / 2.0,
        position.z,
    );
    let pos = [at.x.floor_i32(), at.y.floor_i32(), at.z.floor_i32()];
    let delta = [
        at.x - f64::from(pos[0]),
        at.y - f64::from(pos[1]),
        at.z - f64::from(pos[2]),
    ];
    // (axis, step): NORTH, SOUTH, WEST, EAST, UP.
    let mut closest = (1, 1);
    let mut nearest = f64::MAX;
    for (axis, step) in [(2, -1), (2, 1), (0, -1), (0, 1), (1, 1)] {
        let mut n = pos;
        n[axis] += step;
        if !facts.get(world.block(n[0], n[1], n[2])).full_collision {
            let d = if step > 0 {
                1.0 - delta[axis]
            } else {
                delta[axis]
            };
            if d < nearest {
                nearest = d;
                closest = (axis, step);
            }
        }
    }
    let push = f64::from(closest.1 as f32 * speed);
    let v = velocity.scale(0.75);
    match closest.0 {
        0 => Vec3::new(push, v.y, v.z),
        1 => Vec3::new(v.x, push, v.z),
        _ => Vec3::new(v.x, v.y, push),
    }
}

#[cfg(test)]
mod level_up_sound;

/// Player experience (Player.giveExperiencePoints / getXpNeededForNextLevel).
#[derive(Clone, Copy, Debug, Default)]
pub struct Experience {
    pub level: i32,
    pub progress: f32,
    pub total: i32,
    pub score: i32,
}

/// A player's `Entity.tickCount` and `Player.lastLevelUpTime`. This state belongs
/// to the player entity, not the level or the server's clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct LevelUpSound {
    ticks: i32,
    last: i32,
}

/// A painting (`Painting`, a `HangingEntity`): the block it hangs in, the
/// 2D data value of the direction it faces, and its variant.
#[derive(Clone, Debug)]
pub struct Painting {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub join: crate::join_seq::JoinSeq,
    pub id: u32,
    pub pos: [i32; 3],
    /// Direction.get2DDataValue: south 0, west 1, north 2, east 3.
    pub facing: u8,
    pub variant: std::sync::Arc<str>,
    pub width: i32,
    pub height: i32,
    /// BlockAttachedEntity.checkInterval.
    pub check_interval: u32,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`).
    pub size_answer: Option<crate::pose::SizeAnswer>,
}

/// A cushion (`Cushion`, a `BlockAttachedEntity`): a 1 x 0.25 block pillow
/// that seats a player. It sits on the top face of a block, at the clicked
/// height, and is coloured by its `DyeColor`.
#[derive(Clone, Debug)]
pub struct Cushion {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub join: crate::join_seq::JoinSeq,
    pub id: u32,
    /// `Entity.position`: the bottom centre of the cushion.
    pub position: Vec3,
    /// `BlockAttachedEntity.pos` (the saved `block_pos`).
    pub pos: [i32; 3],
    pub yaw: f32,
    /// `DyeColor` ordinal: white 0, orange 1, ..., black 15.
    pub color: u8,
    /// BlockAttachedEntity.ticksSinceLastCheck.
    pub check_interval: u32,
    /// `Entity.getCustomName` (`CustomName`), copied onto the dropped cushion.
    pub custom_name: Option<horizon_core::nbt::Tag>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`).
    pub size_answer: Option<crate::pose::SizeAnswer>,
}

/// An item frame or glow item frame (`ItemFrame`).
#[derive(Clone, Debug)]
pub struct ItemFrame {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub join: crate::join_seq::JoinSeq,
    pub id: u32,
    pub pos: [i32; 3],
    /// Direction.get3DDataValue: down 0, up 1, north 2, south 3, west 4, east 5.
    pub facing: u8,
    pub glow: bool,
    pub item: Option<crate::items::ItemStack>,
    /// Java `%` remainder of ItemRotation, so -7..=7 in 45 degree steps.
    pub rotation: i8,
    pub drop_chance: f32,
    pub fixed: bool,
    pub invisible: bool,
    /// Ticks lived (`Entity.tickCount`); survival is rechecked every 100 ticks.
    pub check_interval: u32,
    /// `Entity.getCustomName` (`CustomName`), copied onto the dropped frame.
    pub custom_name: Option<horizon_core::nbt::Tag>,
    pub random: EntityRandom,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`).
    pub size_answer: Option<crate::pose::SizeAnswer>,
}

/// An armor stand (`ArmorStand`).
#[derive(Clone, Debug)]
pub struct ArmorStand {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.xRot`: kept for `/tp` and `Rotation`; the kind turns only in yaw.
    pub pitch: f32,
    /// When it joined its list ([`crate::join_seq`]); set by the list, not by the spawn site.
    pub join: crate::join_seq::JoinSeq,
    pub fire_ticks: i32,
    pub health: f32,
    /// `LivingEntity.deathTime`: ticks since the health ran out, counted by
    /// `tickDeath` while the stand is dead but not yet removed.
    pub death_time: i32,
    /// `LivingEntity.hurtTime`: counted down in `baseTick` while above 0.
    pub hurt_time: i32,
    /// `LivingEntity.absorptionAmount`: loaded unclamped
    /// (`internalSetAbsorptionAmount`) and saved live; no stand tick changes it.
    pub absorption_amount: f32,
    /// `LivingEntity.activeEffects`, in the mob store's shape: an armor stand
    /// is a `LivingEntity`, so `/effect give` applies to it (its
    /// `isAffectedByPotions` false only keeps potions off it) and the save
    /// writes `active_effects`.
    pub effects: Vec<crate::mobs::StoredEffect>,
    /// The weaker instances hidden behind an active effect, by effect id.
    pub effect_chains: Vec<crate::effects::EffectInstance>,
    /// The effects above given with `hideParticles`: no swirls for them.
    pub hidden_effects: Vec<&'static str>,
    /// The effects above that are ambient, whose swirls are faint.
    pub ambient_effects: Vec<&'static str>,
    /// `Entity`'s air supply (`Air`): refills by 4 a tick below the max (300).
    pub air_supply: i32,
    /// `LivingEntity` shared flag 7 (`FallFlying`): `updateFallFlying`
    /// clears it in `aiStep` when the stand cannot glide.
    pub fall_flying: bool,
    /// `LivingEntity.fallFlyTicks`: ticks spent fall-flying, counted after
    /// `aiStep`; not saved, so a loaded stand starts at 0.
    pub fall_fly_ticks: i32,
    /// `Entity.tickCount`: advanced once per tick the stand ticks (in a
    /// ticking chunk), before its effects tick, so an infinite effect's
    /// `MobEffectInstance.tickServer` reads the same count vanilla's does
    /// (`count % interval` phase). Not saved; a loaded stand starts at 0.
    pub age: i32,
    /// The attribute modifiers its active effects hold on its live map, as
    /// (attribute, modifier id) pairs: a mod effect's declared ids are not
    /// in the vanilla table the modifier reconcile removes by, so the
    /// reconcile records what it applied here and removes by it when the
    /// effect goes. Rebuilt by the reconcile from the active effects;
    /// not saved (the packed modifiers themselves are, in `attributes`).
    pub effect_modifiers: Vec<(&'static str, String)>,
    pub id: u32,
    pub position: Vec3,
    /// `Entity.xo`, `yo`, `zo`: the position at the start of the tick, which
    /// the renderer blends toward `position` by the partial tick.
    pub previous: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
    /// `yRot`, which the body follows (`ArmorStand.tickHeadTurn`: `yBodyRot`).
    pub yaw: f32,
    /// `yRotO`: the yaw at the start of the tick.
    pub previous_yaw: f32,
    /// `LivingEntity.yBodyRot` on the server. Remote stands interpolate `yaw` directly.
    pub body_yaw: f32,
    /// `LivingEntity.yBodyRotO`: the stand's body yaw at the start of the tick.
    pub previous_body_yaw: f32,
    /// `LivingEntity.yHeadRot`: the stand's head yaw.
    pub head_yaw: f32,
    /// `LivingEntity.yHeadRotO`: the stand's head yaw at the start of the tick.
    pub previous_head_yaw: f32,
    /// `Entity.xRotO`: the pitch at the start of the tick, snapped with
    /// `previous_yaw` so a previous rotation never mixes two poses.
    pub previous_pitch: f32,
    /// Every `EquipmentSlot`, by ordinal: mainhand, offhand, feet, legs, chest,
    /// head, body, saddle. Vanilla's `canUseSlot` refuses body and saddle only
    /// for interaction; `setItemSlot` and the save keep them.
    pub equipment: horizon_items::equipment::Equipment,
    pub small: bool,
    pub show_arms: bool,
    pub no_base_plate: bool,
    pub invisible: bool,
    pub marker: bool,
    /// Its `minecraft:scale` attribute (`LivingEntity.getScale`), which sizes its box as any
    /// living entity's: servers build balls, NPC parts and holograms from scaled stands.
    pub scale: f32,
    /// Its `minecraft:camera_distance` attribute, read while a server's camera is on it.
    pub camera_distance: f64,
    /// `Entity.isNoGravity` (`NoGravity` in the save). `ArmorStand.hasPhysics`
    /// is false with it, as with `Marker`: `travel` does nothing, so the stand
    /// never moves, and the blocks it stands in do not touch it.
    pub no_gravity: bool,
    /// `Entity.noPhysics`. `None` is `!hasPhysics()` (`Marker` or `NoGravity`),
    /// which `ArmorStand.readAdditionalSaveData` recomputes on every load;
    /// `Some` is a mod's write, which lasts only until the stand is saved and
    /// loaded again.
    pub no_physics: Option<bool>,
    /// `CustomName`: the text of a hologram.
    pub custom_name: Option<crate::text::Text>,
    /// `CustomNameVisible`.
    pub name_visible: bool,
    /// Game time of the last hit (the wobble and the second-hit window).
    pub last_hit: i64,
    /// `DATA_HEAD_POSE` to `DATA_RIGHT_LEG_POSE`: head, body, left arm, right
    /// arm, left leg, right leg, in degrees (`POSE_KEYS` order).
    pub pose: [[f32; 3]; 6],
    /// `Entity.vehicle` on a server's client (`SetPassengers`): the mob it
    /// rides, which seats it every tick (`positionRider`), as NPC plugins hang
    /// a second name over a player's head.
    pub vehicle: Option<u32>,
    /// `ArmorStand.disabledSlots`: bit `filterFlag` locks a slot, bit
    /// `filterFlag + 8` takes from it and bit `filterFlag + 16` puts into it.
    pub disabled_slots: i32,
    /// Server-only `LivingEntity.lastPos` for location-based enchantments.
    pub enchantment_block: Option<BlockPos>,
    /// `Entity.fallDistance`, also used by `LivingEntity.checkFallDamage`'s landing callback.
    /// Each downward movement is narrowed to float before adding to this double.
    pub enchantment_fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: set by a cobweb or powder snow the stand is in
    /// ([`ArmorStand::stick_in_blocks`]), it scales the next move once and stops it.
    pub stuck: Vec3,
    /// A lit campfire set it alight this tick (`Entity.igniteForTicks`, which clears the freeze).
    pub campfire_lit: bool,
    /// Last equipment seen by `collectEquipmentChanges`; not saved to NBT.
    pub enchantment_equipment: horizon_items::equipment::Equipment,
    /// What Soul Speed in each slot adds to its `movement_efficiency` while it is active there
    /// (`LivingEntity.activeLocationDependentEnchantments`); not saved to NBT.
    pub soul_speed: [Option<f64>; 8],
    /// The live attribute map (`AttributeMap`), built when an item with
    /// attribute modifiers is worn or it is read.
    pub live: crate::living_attributes::LivingAttributes,
    /// `Entity.firstTick`: true until its first tick has run.
    pub first_tick: bool,
    /// `Entity.mainSupportingBlockPos` after the last move.
    pub support: horizon_world::ground_support::GroundState,
    /// Its `AttributeMap` holds a `movement_speed` instance, which
    /// `AttributeMap.pack` saves. `LivingEntity.aiStep`'s `removeFrost` makes it
    /// (`getAttribute`) on the stand's first server tick, and a save that lists
    /// it loads it back, so a stand summoned this tick has none yet.
    pub speed_instance: bool,
    /// What a tick that changed nothing started from (see [`StandRestKey`]); None after a tick
    /// that changed something, or one that could not be proven to change nothing next time.
    pub rest: Option<StandRestKey>,
    /// Set by every mutable access ([`crate::join_seq::Joined::touch`]), cleared when the state
    /// sent to the network was built from the stand as it is.
    pub sync_dirty: bool,
    /// `NAME_TAG_DISTANCE` and `BELOW_NAME_DISTANCE` from server attribute updates.
    pub nameplate: crate::entities::nameplate::NameplateDistances,
    /// `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS` membership of
    /// `minecraft:armor_stand`, resolved from the world's entity type tags:
    /// vanilla asks the tag before leather boots, so a datapack that adds
    /// the stand lets it walk on powder snow barefoot.
    pub powder_snow_walkable: bool,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims`, `box_size` and `bounds` use it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
/// Everything the physics and environment phases of a stand's tick read: its own movement state,
/// the gravity its fall reads (`get_gravity`: the `minecraft:gravity` attribute, or none under
/// `NoGravity`), the identity and write count of the block containers around it, and the world
/// border. A tick that starts from a key and ends at the same key is a fixed point of those
/// phases: they are functions of the key alone (when no mod listens and nothing can stop it), so
/// the next tick from that key does nothing either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandRestKey {
    pub position: [u64; 3],
    pub velocity: [u64; 3],
    pub on_ground: bool,
    pub fire_ticks: i32,
    pub health: u32,
    pub fall_distance: u64,
    pub gravity: u64,
    pub support: horizon_world::ground_support::GroundState,
    /// marker, no_gravity, invisible, small, leather boots, no_physics set, no_physics value.
    pub flags: [bool; 7],
    pub blocks: crate::world::RegionStamp,
    pub border: [u64; 4],
}
/// The fluid a stand travels in (`LivingEntity.travelInFluid`: water first,
/// then lava), from the heights `Entity::push_by_fluid` measured.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum StandMedium {
    Air,
    Water,
    /// `shallow`: `isInShallowFluid(LAVA)`, the lava is no deeper than
    /// `getFluidJumpThreshold` (0.4 for a stand, whose eyes are above 0.4).
    Lava {
        shallow: bool,
    },
}

/// One travel's shaped movement: the tiny-motion-clamped velocity and
/// the delta `LivingEntity.travel` moves by this tick (fluid first, then
/// fall-flying, then air), before a stuck block scales it.
#[derive(Clone, Copy)]
struct StandMove {
    clamped: Vec3,
    wanted: Vec3,
    gliding: bool,
    climbable: bool,
}
/// What a stand's travel carries from [`ArmorStand::tick_move`] to
/// [`ArmorStand::tick_settle`].
#[derive(Clone, Copy)]
pub struct StandStep {
    falling: bool,
    friction: f32,
    /// `LivingEntity.travelFallFlying` already shaped this tick's move, so
    /// the settle adds no air gravity or drag after it.
    gliding: bool,
}

impl crate::join_seq::Joined for ExperienceOrb {
    fn join_seq(&self) -> crate::join_seq::JoinSeq {
        self.join
    }

    fn set_join_seq(&mut self, join: crate::join_seq::JoinSeq) {
        self.join = join;
        self.enter_section();
    }
}

impl crate::join_seq::Joined for ArmorStand {
    fn join_seq(&self) -> crate::join_seq::JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, seq: crate::join_seq::JoinSeq) {
        self.join = seq;
    }
    /// Every `&mut ArmorStand` a list hands out comes through here: what the network was last
    /// told of this stand may no longer be true.
    fn touch(&mut self) {
        self.sync_dirty = true;
    }
}

crate::impl_joined!(Painting, Cushion, ItemFrame);

impl crate::join_seq::Joined for ItemEntity {
    fn join_seq(&self) -> crate::join_seq::JoinSeq {
        self.join
    }

    fn set_join_seq(&mut self, join: crate::join_seq::JoinSeq) {
        self.join = join;
        self.enter_section();
    }
    /// Dropped items are found by box through their list's cell grid (`join_seq/grid.rs`): a blast's drops can
    /// number in the tens of thousands.
    fn grid_point(&self) -> Option<[f64; 3]> {
        Some([self.position.x, self.position.y, self.position.z])
    }
}
horizon_mod_runtime::impl_attachment_lifetime!(
    ItemEntity,
    ExperienceOrb,
    ArmorStand,
    Painting,
    Cushion,
    ItemFrame
);

#[cfg(test)]
#[path = "entities/attachment_lifetime_tests.rs"]
mod attachment_lifetime_tests;

#[cfg(test)]
mod experience_tests;

#[cfg(test)]
fn dropped_item(at: Vec3, stack: ItemStack) -> ItemEntity {
    ItemEntity {
        random: EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        id: 1,
        thrower: None,
        target: None,
        stack,
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        on_ground: false,
        support: Default::default(),
        vertical_collision: false,
        horizontal_collision: false,
        age: 0,
        pickup_delay: 0,
        bob_offset: 0.0,
        ticks: 0,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        size_answer: None,
        last_move: None,
    }
}

#[cfg(test)]
mod armor_stand_light_tests;
#[cfg(test)]
mod armor_stand_render_tests;
#[cfg(test)]
mod destroyed_bundle_environment_tests;
#[cfg(test)]
mod fire_environment_tests;
#[cfg(test)]
mod honey_slide_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod slime_bounce_tests;
#[cfg(test)]
mod unstuck_tests;
#[cfg(test)]
mod world_border_tests;

#[cfg(test)]
mod entity_collision_tests {
    use super::honey_slide_tests::falling_item;
    use super::*;

    /// `Entity.collide` stops an item at the entities that `canBeCollidedWith` it: dropped
    /// above a boat's box (or a still happy ghast's) it lands on the box's top and rests,
    /// where with no box it falls to the floor of the scene.
    #[test]
    #[ignore = "daily"]
    fn an_item_lands_on_an_entity_box_under_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        world.set(20, 3, 20, stone).unwrap();
        let rest = |boxes: &[Aabb]| {
            let mut item = falling_item(20.5, 12.0, 20.5, 0.0, 0.0, 0.0);
            item.id = 1;
            for _ in 0..80 {
                item.tick(
                    &world,
                    &assets.registry,
                    facts,
                    collision,
                    false,
                    &fluids,
                    boxes,
                    None,
                    None,
                );
            }
            item.position.y
        };
        // The stone's top is at 4.0; a box from 5.0 to 9.0 is in the way.
        let platform = Aabb::new(Vec3::new(19.0, 5.0, 19.0), Vec3::new(22.0, 9.0, 22.0));
        assert!((rest(&[]) - 4.0).abs() < 1.0e-6, "on the stone with no box");
        assert!(
            (rest(&[platform]) - 9.0).abs() < 1.0e-6,
            "on top of the box, at its top"
        );
    }

    /// `WebBlock.entityInside` / `PowderSnowBlock.entityInside` make an item stuck: a
    /// fast item sliding into a cobweb is stopped inside it, in powder snow it is slowed.
    #[test]
    #[ignore = "daily"]
    fn a_cobweb_and_powder_snow_slow_an_item() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let state = |n: &str| assets.registry.default_state(n).unwrap();
        for x in 16..32 {
            world.set(x, 3, 20, state("minecraft:stone")).unwrap();
        }
        let mut slide = |block: Option<&str>| {
            world
                .set(21, 4, 20, state(block.unwrap_or("minecraft:air")))
                .unwrap();
            let mut item = falling_item(20.5, 4.0, 20.5, 0.4, 0.0, 0.0);
            item.id = 1;
            for _ in 0..12 {
                item.tick(
                    &world,
                    &assets.registry,
                    facts,
                    collision,
                    false,
                    &fluids,
                    &[],
                    None,
                    None,
                );
            }
            item.position.x
        };
        let free = slide(None);
        let web = slide(Some("minecraft:cobweb"));
        let snow = slide(Some("minecraft:powder_snow"));
        assert!(free > 21.4, "an unobstructed item slides on to {free}");
        assert!(
            web > 20.8 && web < free - 0.3,
            "the web holds it: {web} vs {free}"
        );
        assert!(snow < free, "powder snow slows it: {snow} vs {free}");
    }

    /// `PowderSnowBlock.getCollisionShape` for an item: one that has fallen over 2.5 blocks
    /// lands on the 0.9 high falling shape, as a falling stand does (vanilla 26.3: an item
    /// dropped 6 blocks stops at y 301.9 on powder snow at 301).
    #[test]
    #[ignore = "daily"]
    fn an_item_falling_far_lands_on_top_of_powder_snow() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        world.set(20, 10, 20, snow).unwrap();
        let top = 10.0 + f64::from(0.9f32);
        let drop = |fall_distance: f64| {
            let mut item = falling_item(20.5, 11.2, 20.5, 0.0, -0.5, 0.0);
            item.fall_distance = fall_distance;
            item.tick(
                &world,
                &assets.registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                None,
                None,
            );
            (item.position.y, item.support.supporting_block)
        };
        let (landed, support) = drop(3.0);
        assert_eq!(
            support,
            Some(horizon_core::position::BlockPos::new(20, 10, 20))
        );
        assert!(
            (landed - top).abs() < 1.0e-9,
            "a fall over 2.5 blocks lands on the falling shape, y={landed}"
        );
        let (short, support) = drop(1.0);
        assert!(short < top, "a short fall goes into the snow");
        assert_eq!(support, None);
    }

    #[test]
    fn obstacle_grid_returns_only_the_boxes_near_an_item() {
        // A boat every 100 blocks along a line, 1000 of them.
        let boat = |x: f64| {
            Aabb::new(
                Vec3::new(x, 64.0, 0.0),
                Vec3::new(x + 1.375, 64.5625, 1.375),
            )
        };
        let mut grid = ObstacleGrid::new((0..1000).map(|i| boat(f64::from(i) * 100.0)).collect());
        let mut out = Vec::new();
        // Around the 7th boat: only it.
        let area = Aabb::new(Vec3::new(699.0, 63.0, -1.0), Vec3::new(701.0, 66.0, 1.0));
        grid.near(area, &mut out);
        assert_eq!(out, vec![boat(700.0)]);
        // Between two boats: none.
        let area = Aabb::new(Vec3::new(750.0, 63.0, 0.0), Vec3::new(751.0, 66.0, 1.0));
        grid.near(area, &mut out);
        assert!(out.is_empty());
        // A box spanning cells is found from any of them, once.
        let wide = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 1.0, 1.0));
        let mut grid = ObstacleGrid::new(vec![wide]);
        let area = Aabb::new(Vec3::new(17.0, 0.0, 0.0), Vec3::new(18.0, 1.0, 1.0));
        grid.near(area, &mut out);
        assert_eq!(out, vec![wide]);
    }

    #[test]
    fn obstacle_grid_leaves_out_a_movers_riders_and_answers_a_huge_area_at_once() {
        let unit = |x: f64| Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x + 1.0, 65.0, 1.0));
        // The shulker at x = 2 rides stand 7; the one at x = 0 and the boat
        // at x = 4 ride nothing.
        let mut grid = ObstacleGrid::with_roots(
            vec![unit(0.0), unit(2.0), unit(4.0)],
            vec![None, Some(7), None],
        );
        let mut out = Vec::new();
        let area = Aabb::new(Vec3::new(-1.0, 63.0, -1.0), Vec3::new(6.0, 66.0, 2.0));
        grid.near_except(area, Some(7), &mut out);
        assert_eq!(out, vec![unit(0.0), unit(4.0)], "stand 7 ignores its rider");
        grid.near_except(area, Some(8), &mut out);
        assert_eq!(
            out,
            vec![unit(0.0), unit(2.0), unit(4.0)],
            "stand 8 does not"
        );
        // A stand loaded with Motion 1e10 asks for an area 1e10 blocks long
        // (about 1.25e9 cells): the boxes in it come back in order, at once.
        let huge = Aabb::new(Vec3::new(-1.0, 63.0, -1.0), Vec3::new(1.0e10, 66.0, 2.0));
        let start = std::time::Instant::now();
        grid.near(huge, &mut out);
        assert_eq!(out, vec![unit(0.0), unit(2.0), unit(4.0)]);
        let far = Aabb::new(
            Vec3::new(-1.0e300, 63.0, -1.0),
            Vec3::new(1.0e300, 66.0, 2.0),
        );
        grid.near(far, &mut out);
        assert_eq!(out.len(), 3);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }

    /// A farm: 5000 drops and 1000 separated vehicles. Run with `-- --ignored --nocapture`.
    #[test]
    #[ignore = "timing"]
    fn obstacle_grid_beats_scanning_every_box_for_a_big_farm() {
        let boat = |i: u32| {
            let (x, z) = (f64::from(i % 40) * 6.0, f64::from(i / 40) * 6.0);
            Aabb::new(
                Vec3::new(x, 64.0, z),
                Vec3::new(x + 1.375, 64.5625, z + 1.375),
            )
        };
        let boxes: Vec<Aabb> = (0..1000).map(boat).collect();
        let items: Vec<Aabb> = (0..5000)
            .map(|i| {
                let (x, z) = (f64::from(i % 70) * 3.4, f64::from(i / 70) * 3.4);
                Aabb::new(Vec3::new(x, 64.0, z), Vec3::new(x + 0.25, 64.25, z + 0.25))
            })
            .collect();
        let start = std::time::Instant::now();
        let mut hits = 0;
        for item in &items {
            let area = item.inflate(Vec3::new(1.0, 1.0, 1.0));
            hits += boxes.iter().filter(|b| b.intersects(area)).count();
        }
        let scan = start.elapsed();
        let mut grid = ObstacleGrid::new(boxes);
        let start = std::time::Instant::now();
        let (mut out, mut found) = (Vec::new(), 0);
        for item in &items {
            grid.near(item.inflate(Vec3::new(1.0, 1.0, 1.0)), &mut out);
            found += out.len();
        }
        let binned = start.elapsed();
        assert_eq!(hits, found);
        println!("scan {scan:?}, grid {binned:?}");
    }
}

#[cfg(test)]
mod armor_stand_motion_tests;
#[cfg(test)]
mod dropped_item_light_tests;
#[cfg(test)]
mod experience_cost_tests;
#[cfg(test)]
mod item_destroyed_tests;
#[cfg(test)]
mod lava_cauldron_probe_tests;
#[cfg(test)]
mod orb_lava_shape_tests;
#[cfg(test)]
mod orb_lava_tests;
#[cfg(test)]
mod orb_underwater_tests;
#[cfg(test)]
mod render_light_tests;
#[cfg(test)]
mod stand_effect_tests;
