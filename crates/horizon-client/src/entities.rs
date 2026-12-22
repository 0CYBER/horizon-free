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

mod fluids;
mod item_damage;
pub use item_damage::ItemHits;
mod item_environment;
mod item_fall;
mod item_fire;
mod item_merge;
mod item_move;
mod item_no_physics;
pub mod nameplate;
mod obstacles;
pub use fluids::{
    fall_reset_hit, fluid_flow, update_entity_fluids, update_entity_fluids_with_budget,
    update_entity_water, water_clip,
};
pub use item_merge::{ItemCells, merge_with_neighbours};
pub use obstacles::ObstacleGrid;

#[cfg(test)]
mod drop_motion_tests {
    use super::drop_motion;
    use horizon_core::random::{LegacyRandom, RandomSource};

    /// Vanilla 26.4's own `Mth` and `LegacyRandomSource(7)` running
    /// `createItemStackToDrop`'s arithmetic: three throws along the view,
    /// then two scattered drops, bit for bit, then the random's next int.
    #[test]
    fn drops_match_vanillas_motion_bit_for_bit() {
        let mut r = LegacyRandom::new(7);
        let bits = |v: [f64; 3]| v.map(|c| c.to_bits() as i64);
        let thrown = [
            (
                0.0,
                0.0,
                [
                    -4658604453255681268,
                    4595435376155295744,
                    4598847571894135436,
                ],
            ),
            (
                37.5,
                -21.25,
                [
                    -4627866413966119769,
                    4597245257657090048,
                    // Vanilla's `Math.sin` is HotSpot's intrinsic, which rounds this
                    // one a bit lower on AArch64 than on x86-64 (`jmath`).
                    if cfg!(target_arch = "aarch64") {
                        4597448182003169682
                    } else {
                        4597448182003169683
                    },
                ],
            ),
            (
                -123.4,
                60.0,
                [
                    4593474584277402299,
                    -4626281767924400128,
                    -4631966169946465542,
                ],
            ),
        ];
        for (yaw, pitch, want) in thrown {
            assert_eq!(
                bits(drop_motion(&mut r, yaw, pitch, false)),
                want,
                "{yaw} {pitch}"
            );
        }
        let scattered = [
            [
                -4634512480041697280,
                4596373779801702400,
                -4661085178024689664,
            ],
            [
                4600899750303105024,
                4596373779801702400,
                -4629160881534533632,
            ],
        ];
        for want in scattered {
            assert_eq!(bits(drop_motion(&mut r, 0.0, 0.0, true)), want);
        }
        assert_eq!(r.next_int(), 357425922);
    }

    /// A scattered drop takes two floats and rises at 0.2; one along the view
    /// (south, level) takes four and goes about 0.3 along +z.
    #[test]
    fn drops_scatter_or_follow_the_view_in_vanillas_draws() {
        let (mut r, mut after) = (LegacyRandom::new(7), LegacyRandom::new(7));
        let v = drop_motion(&mut r, 90.0, 30.0, true);
        let pow = f64::from(after.next_float() * 0.5);
        after.next_float();
        assert_eq!(v[1], f64::from(0.2f32));
        assert!((v[0].hypot(v[2]) - pow).abs() < 1.0e-3);
        let v = drop_motion(&mut r, 0.0, 0.0, false);
        (0..4).for_each(|_| _ = after.next_float());
        assert!(v[0].abs() <= 0.02 && (v[2] - 0.3).abs() <= 0.02, "{v:?}");
        assert!((v[1] - 0.1).abs() <= 0.1, "{v:?}");
        assert_eq!(r.next_int(), after.next_int());
    }
}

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
struct ItemWater<'a, F> {
    position: Vec3,
    velocity: Vec3,
    width: f32,
    random: &'a mut horizon_core::random::LegacyRandom,
    splash: &'a mut F,
}
impl<F: FnMut(ItemSplash)> horizon_world::water_splash::WaterSplashWorld for ItemWater<'_, F> {
    type Error = std::convert::Infallible;
    type Entity = ();
    type Sound = ();
    fn this_entity(&self) {}
    fn controlling_passenger(&mut self) -> Result<Option<()>, Self::Error> {
        Ok(None)
    }
    fn velocity(&mut self, _: ()) -> Result<Vec3, Self::Error> {
        Ok(self.velocity)
    }
    fn splash_sound(&mut self, _: bool) -> Result<(), Self::Error> {
        Ok(())
    }
    fn random_float(&mut self) -> Result<f32, Self::Error> {
        Ok(self.random.next_float())
    }
    fn random_double(&mut self) -> Result<f64, Self::Error> {
        Ok(self.random.next_double())
    }
    fn play_sound(&mut self, _: (), volume: f32, pitch: f32) -> Result<(), Self::Error> {
        let at = [self.position.x, self.position.y, self.position.z];
        (self.splash)(ItemSplash::Sound { at, volume, pitch });
        Ok(())
    }
    fn position(&self) -> Vec3 {
        self.position
    }
    fn width(&self) -> f32 {
        self.width
    }
    fn particle(
        &mut self,
        kind: horizon_world::water_splash::SplashParticle,
        position: Vec3,
        velocity: Vec3,
    ) -> Result<(), Self::Error> {
        (self.splash)(ItemSplash::Particle {
            bubble: matches!(kind, horizon_world::water_splash::SplashParticle::Bubble),
            at: [position.x, position.y, position.z],
            velocity: [velocity.x, velocity.y, velocity.z],
        });
        Ok(())
    }
    fn splash_event(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}
/// Environment results needed by the entity owner, including lethal lava damage.
#[derive(Debug)]
pub struct ItemEnvironmentTick {
    pub alive: bool,
    pub lava_hurt: bool,
    /// The `entity_damage` events its block hits post at its own position
    /// (`ItemEntity.hurtServer`).
    pub damage_events: u32,
    /// `Entity.applyEffectsFromBlocks` put the burning item out: water or rain
    /// cleared its fire after it had burned, so the hiss plays.
    pub extinguished: bool,
    /// `ItemStack.onDestroyed` of the damage that emptied the health: the
    /// stacks the destroyed item left, which `ItemUtils.onContainerDestroyed`
    /// adds to the level where it lay.
    pub spilled: Vec<ItemStack>,
}
impl ItemEnvironmentTick {
    pub fn should_play_lava_hurt_sound(&self, tick: u32) -> bool {
        self.lava_hurt && (!self.alive || tick.is_multiple_of(10))
    }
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
        self.live
            .built()
            .and_then(|map| {
                map.value_of(
                    "minecraft:gravity",
                    horizon_world::attribute_map::ValueKind::Computed,
                )
                .ok()
            })
            .unwrap_or(0.08)
    }
    /// The code's reading of `Entity.isPushedByFluid` for a marker stand: it
    /// takes no fluid push and is never in water.
    fn is_pushed_by_fluid(&self) -> bool {
        !self.marker
    }
}
#[cfg(test)]
mod armor_stand_gravity_tests {
    use super::*;
    use crate::entity_rules::EntityRules;
    use horizon_world::attributes::{Modifier, Operation};
    use std::sync::Arc;

    /// `LivingEntity.getDefaultGravity` is `getAttributeValue(Attributes.GRAVITY)`:
    /// 0.08 by default (the gravity attribute: default 0.08, range -1..1), and
    /// a base set plus a modifier move it, as writing the attribute on a stand
    /// does. `NoGravity` still zeroes the gravity it is asked for.
    #[test]
    fn a_stand_takes_its_gravity_from_its_attribute() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        assert_eq!(stand.get_default_gravity(), 0.08);
        assert_eq!(stand.get_gravity(), 0.08);
        let bits = |v: f64| format!("{:016x}", v.to_bits());
        let catalog = Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [
                    {"id": "minecraft:gravity", "default": bits(0.08), "min": bits(-1.0), "max": bits(1.0), "syncable": true},
                ],
                "entities": {"minecraft:armor_stand": {"minecraft:gravity": bits(0.08)}},
            }))
            .unwrap(),
        );
        let modifier = Modifier::new("test:light", -0.125, Operation::AddValue).unwrap();
        let edited = stand.live.edit(
            &catalog,
            "minecraft:armor_stand",
            "minecraft:gravity",
            true,
            Vec::new,
            |instance, observer| {
                instance.set_base_value(0.25, observer)?;
                instance.add_transient(modifier.clone(), observer)
            },
        );
        assert_eq!(edited, Some(()));
        // Base 0.25 with an ADD_VALUE -0.125 modifier computes 0.125.
        assert_eq!(stand.get_default_gravity(), 0.125);
        assert_eq!(stand.get_gravity(), 0.125);
        stand.no_gravity = true;
        assert_eq!(stand.get_gravity(), 0.0);
    }
}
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
    /// whether the move was applied. `None` while idle or without physics,
    /// where `checkFallDamage` does not run.
    pub fall_move: Option<(Vec3, Vec3, bool)>,
    prior_fall: f64,
}
impl ItemStep {
    /// The landing position and accumulated fall distance, before block contact.
    pub fn landed(&self) -> Option<(BlockPos, f64)> {
        self.landed
    }

    /// The attempted displacement before collision clipping, used to order the block sweep.
    pub fn original_movement(&self) -> Option<Vec3> {
        self.movement
            .filter(|_| self.fall_move.is_some_and(|(_, _, applied)| applied))
    }
}
#[cfg(test)]
impl ItemEntity {
    /// A whole `ItemEntity.tick` for the unit tests, in the order the game
    /// runs it: fluid push, move, bubble column, settle, fluid push.
    pub(crate) fn tick(
        &mut self,
        world: &World,
        registry: &horizon_world::registry::BlockRegistry,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        no_physics: bool,
        fluids: &crate::motion::FluidResources,
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&BoundMovementProperties>,
    ) -> bool {
        let context = crate::test_resources::server_loop_context();
        let before = self.velocity;
        let (water, lava) = self.update_fluids(world, fluids, context);
        self.water_entry(water > 0.0, self.ticks == 0, before, &mut |_| {});
        self.lava_fall(lava > 0.0);
        let step = self.tick_move(
            world,
            facts,
            collision,
            no_physics,
            (water, lava),
            entity_boxes,
            border,
            blocks,
            context,
        );
        crate::motion::bubble_column_push(
            world,
            registry,
            facts,
            collision,
            self.bounds(),
            &mut self.velocity,
        );
        let alive = self.tick_settle(world, facts, no_physics, step, blocks, context);
        let before = self.velocity;
        let (water, _) = self.update_fluids(world, fluids, context);
        self.water_entry(water > 0.0, false, before, &mut |_| {});
        alive
    }
}
impl ItemEntity {
    /// `PersistentEntitySectionManager.Callback.onMove` appends the item to the section it
    /// moves into, as joining appends it to its first.
    pub fn enter_section(&mut self) {
        self.section_order = NEXT_ITEM_SECTION_ORDER.fetch_add(1, Ordering::Relaxed);
    }
    /// The item's own tick moved it here from `from`: into another section, it is filed
    /// there after the items already in it.
    pub fn moved_from(&mut self, from: Vec3) {
        if SectionPos::containing(from) != SectionPos::containing(self.position) {
            self.enter_section();
        }
    }
    /// A move by something other than the item's own tick (a piston, a teleport): into
    /// another section, it is filed there after the items already in it.
    pub fn set_position(&mut self, position: Vec3) {
        if self.join.is_joined()
            && SectionPos::containing(self.position) != SectionPos::containing(position)
        {
            self.enter_section();
        }
        self.position = position;
    }
    pub const WIDTH: f64 = 0.25;
    /// `EntityType.ITEM` declares `eyeHeight(0.2125F)`: an item is lit from the
    /// block its eye is in, most of a block above the one its base rests in.
    /// Vanilla's `eyeHeight` is a `float`, widened to `double` by
    /// `Entity.getEyeY`, so this is the widened `f32`, not the `f64` literal.
    pub const EYE_HEIGHT: f64 = 0.2125f32 as f64;
    /// Vanilla `[width, height, eye_height]` (`EntityType.ITEM`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [
            Self::WIDTH as f32,
            Self::WIDTH as f32,
            Self::EYE_HEIGHT as f32,
        ]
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
            .map_or(Self::EYE_HEIGHT, |[_, _, e]| f64::from(e))
    }
    /// `Entity.getLightProbePosition(partialTick)` for a dropped item: the eye
    /// position (`getEyePosition`) over the position drawn this frame
    /// (`getPosition(partialTick)`), not this tick's own.
    pub fn light_probe(&self, partial: f64) -> [f64; 3] {
        [
            self.previous.x + (self.position.x - self.previous.x) * partial,
            self.previous.y + (self.position.y - self.previous.y) * partial + self.eye_height(),
            self.previous.z + (self.position.z - self.previous.z) * partial,
        ]
    }
    /// `EntityRenderer.getPackedLightCoords` for a dropped item: the level's
    /// sky light over the block light of the cell it is lit from, which
    /// `EntityRenderer.getBlockLightLevel` puts at 15 while the item
    /// `isOnFire`. `light` is the level's packed light (sky high, block low);
    /// `environment_tick` clears the fire ticks of a fire-immune stack, as
    /// `ItemEntity.fireImmune` makes it never on fire.
    pub fn render_light(&self, light: u8) -> u32 {
        let block = if self.fire_ticks > 0 { 15 } else { light & 15 };
        (u32::from(light >> 4) * 16) | ((u32::from(block) * 16) << 8)
    }
    #[inline]
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        let fh = f64::from(height);
        let position = self.position;
        let (min, max) = (
            Vec3::new(position.x - h, position.y, position.z - h),
            Vec3::new(position.x + h, position.y + fh, position.z + h),
        );
        // With a finite, non-negative size (mod answers are bounded to that
        // at ask time, and vanilla is) and a non-NaN position, the corners
        // are ordered and `Aabb::new`'s Java min/max return them unchanged.
        // Otherwise (a NaN position collapses that axis to its min corner
        // under `new`) keep the long way.
        if position.x.is_nan()
            || position.y.is_nan()
            || position.z.is_nan()
            || !(h >= 0.0 && h.is_finite() && fh >= 0.0 && fh.is_finite())
        {
            Aabb::new(min, max)
        } else {
            Aabb::new_ordered(min, max)
        }
    }
    /// `ItemEntity.hurtServer`'s health: `amount` off the health, and an item
    /// whose health reaches 0 is destroyed at once (`ItemStack.onDestroyed`,
    /// then `discard`), so what it held leaves it here. None while the item
    /// survives; the emptied stacks otherwise.
    pub fn hurt(&mut self, amount: i32) -> Option<Vec<ItemStack>> {
        self.health -= amount;
        if self.health > 0 {
            return None;
        }
        // `ItemStack.onDestroyed` runs the item's own arm, and the component
        // the stack holds is the dispatch: a bundle's (`BundleItem.onDestroyed`)
        // `bundle_contents` and a container item's (`BlockItem.onDestroyed`)
        // `container`, which a mod's own item carries in the same way.
        let mut spilled = crate::bundle::destroyed(&mut self.stack);
        spilled.extend(crate::item_data::destroyed_container(&mut self.stack));
        Some(spilled)
    }
    /// The ItemEntity snapshot used by both its move and its noCollision check.
    fn collision_context(&self) -> horizon_world::collision_context::CollisionContext<'static> {
        use horizon_world::collision_context::{
            CollisionContext, CollisionEntity, EntityContextKind,
        };
        CollisionContext::for_entity(
            CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: EntityContextKind::Item,
                y: self.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        )
    }
    /// `Entity.updateFluidInteraction`: water resets the fall, and entering
    /// it after the first tick runs `doWaterSplashEffect` at `velocity`, the
    /// motion before the fluids' currents push it, from the item's own random.
    pub fn water_entry<F: FnMut(ItemSplash)>(
        &mut self,
        in_water: bool,
        first_tick: bool,
        velocity: Vec3,
        splash: &mut F,
    ) {
        if in_water {
            self.fall_distance = 0.0;
        }
        if in_water && !self.was_touching_water && !first_tick {
            // The splash draws from the item's own random, which its escape speed
            // (`moveTowardsClosestSpace`) also draws from: the fuzzer's rows show
            // vanilla's escape value 62 steps further along that random per water entry.
            let width = self.width();
            water_splash_effect(self.position, velocity, width, &mut self.random, splash);
        }
        self.was_touching_water = in_water;
    }
    /// `Entity.moveTowardsClosestSpace` from the middle of the item's box:
    /// towards the nearest side of its block (north, south, west, east or
    /// up) without a full collision cube, at `speed` (`nextFloat() * 0.2 +
    /// 0.1`).
    pub fn move_towards_closest_space(&mut self, world: &World, facts: &BlockFacts, speed: f32) {
        self.velocity = towards_closest_space(
            self.position,
            self.bounds(),
            self.velocity,
            world,
            facts,
            speed,
        );
    }
    /// `ItemEntity.setUnderwaterMovement` / `setUnderLavaMovement`: horizontal
    /// drag is a float (`0.99F` / `0.95F`), and a slow item is lifted by
    /// `5.0E-4F` while slower than `0.06F`.
    fn set_fluid_movement(&mut self, drag: f32) {
        let drag = f64::from(drag);
        let lift = if self.velocity.y < f64::from(0.06_f32) {
            f64::from(5.0e-4_f32)
        } else {
            0.0
        };
        self.velocity = Vec3::new(
            self.velocity.x * drag,
            self.velocity.y + lift,
            self.velocity.z * drag,
        );
    }
    /// The rest of `ItemEntity.tick`, after the bubble column's push: slime,
    /// drag, block contact, age. Returns false when the item should be
    /// removed. The game then runs the fluid push again (`ItemEntity.tick`
    /// refreshes immersion after moving).
    pub fn tick_settle(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        no_physics: bool,
        step: ItemStep,
        blocks: Option<&BoundMovementProperties>,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> bool {
        if step.movement.is_some() {
            // Entity.applyEffectsFromBlocks -> SlimeBlock.stepOn, with the
            // vertical speed the bounce just left (before the air drag).
            if !no_physics {
                self.slime_step_on(world, facts, blocks);
            }
            // `float friction = getAirDrag()` (0.98F); on the ground, times
            // the block's friction as a float, then widened for the scale.
            let mut friction = 0.98_f32;
            if self.on_ground {
                let below = body_on_pos(
                    world,
                    facts,
                    blocks,
                    self.position,
                    self.support.supporting_block,
                    0.999_999,
                );
                friction *= block_friction(context, self.id, "minecraft:item", world, facts, below);
            }
            let friction = f64::from(friction);
            let air = f64::from(0.98_f32);
            self.velocity = Vec3::new(
                self.velocity.x * friction,
                self.velocity.y * air,
                self.velocity.z * friction,
            );
            if self.on_ground && self.velocity.y < 0.0 {
                self.velocity.y *= -0.5;
            }
        }
        if !no_physics {
            // Entity.applyEffectsFromBlocks: stepOn, then checkInsideBlocks.
            // The block sweep itself runs at the batch that ticks the item
            // (Game::sweep_item_inside), where the level host for a part's
            // contact is: the item's own tick sees the world read-only.
            if self.on_ground {
                let p = body_on_pos(
                    world,
                    facts,
                    blocks,
                    self.position,
                    self.support.supporting_block,
                    0.2,
                );
                let state = world.block(p.x, p.y, p.z);
                crate::block_contact::step_on(
                    &facts.get(state).name,
                    crate::block_contact::Contact {
                        entity: self.id as i32,
                        kind: "minecraft:item",
                        state,
                        position: p,
                    },
                );
            }
        }
        if self.velocity.subtract(step.old_velocity).length_squared() > 0.01 {
            self.needs_sync = true;
        }
        if self.age != i16::MIN as i32 {
            self.age = self.age.wrapping_add(1);
        }
        self.age < 6000 && self.position.y >= f64::from(world.shape.min_y - 64)
    }
    /// `Entity.makeStuckInBlock` as `WebBlock.entityInside` and
    /// `PowderSnowBlock.entityInside` call it for an item (which, unlike a
    /// living entity, is stuck whatever block its feet are in): the speed
    /// factor of the last such block the item's box (deflated by `1.0E-5`) is
    /// in.
    fn stuck_multiplier(&self, world: &World, facts: &BlockFacts) -> Option<Vec3> {
        let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (b.min_position(), b.max_position());
        let mut stuck = None;
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    match &*facts.get(world.block(x, y, z)).name {
                        "minecraft:cobweb" => {
                            stuck = Some(Vec3::new(0.25, f64::from(0.05_f32), 0.25));
                        }
                        "minecraft:powder_snow" => {
                            stuck = Some(Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)));
                        }
                        _ => {}
                    }
                }
            }
        }
        stuck
    }
    /// `SlimeBlock.stepOn` for an item on the ground: slow vertical speed
    /// drags the horizontal speed, on idle ticks too.
    fn slime_step_on(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        blocks: Option<&BoundMovementProperties>,
    ) {
        if !self.on_ground {
            return;
        }
        let p = body_on_pos(
            world,
            facts,
            blocks,
            self.position,
            self.support.supporting_block,
            0.2,
        );
        if &*facts.get(world.block(p.x, p.y, p.z)).name != "minecraft:slime_block" {
            return;
        }
        if let Some(scale) = slime_step_on_scale(self.velocity.y) {
            self.velocity.x *= scale;
            self.velocity.z *= scale;
        }
    }

    /// `PistonMovingBlockEntity.causeBounce` for a dropped item. Vanilla then
    /// runs `Entity.move(MoverType.PISTON)`, which leaves the ground on an
    /// upward push; without that, `ItemEntity.tick` skips movement 3 of 4 ticks
    /// while `onGround` with no horizontal speed and gravity eats the bounce.
    pub fn piston_slime_bounce(&mut self, movement: Direction) {
        self.velocity = horizon_world::piston_push::bounce_velocity(movement, self.velocity);
        self.on_ground = false;
        self.needs_sync = true;
        self.support = Default::default();
    }
    /// `HoneyBlock.entityInside` for the honey blocks this item's box is in
    /// (`Entity.checkInsideBlocks`, deflated by `1.0E-5`). Slide sounds and
    /// entity event 53 are skipped (`doesEntityDoHoneyBlockSlideEffects` is
    /// false for an item).
    fn apply_honey_slide(&mut self, world: &World, facts: &BlockFacts) {
        let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if &*facts.get(world.block(x, y, z)).name == "minecraft:honey_block" {
                        self.honey_block_inside([x, y, z]);
                    }
                }
            }
        }
    }
    /// `HoneyBlock.isSlidingDown` then `doSlideMovement`. `getOldDeltaY` /
    /// `getNewDeltaY` wrap the stored velocity the same way they do for every
    /// entity (`vy / 0.98F + 0.08`).
    pub(crate) fn honey_block_inside(&mut self, pos: [i32; 3]) {
        let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
        let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
        let [x, y, z] = pos.map(f64::from);
        if self.on_ground
            || self.position.y > y + 0.9375 - 1.0e-7
            || old_delta_y(self.velocity.y) >= -0.08
        {
            return;
        }
        let dx = (x + 0.5 - self.position.x).abs();
        let dz = (z + 0.5 - self.position.z).abs();
        let overlap = 0.4375 + f64::from(self.width()) / 2.0;
        if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
            return;
        }
        let v = self.velocity;
        let old = old_delta_y(v.y);
        self.velocity = if old < -0.13 {
            let factor = -0.05 / old;
            Vec3::new(v.x * factor, new_delta_y(-0.05), v.z * factor)
        } else {
            Vec3::new(v.x, new_delta_y(-0.05), v.z)
        };
    }
    /// `ItemEntity.tick`'s pickup delay countdown: one tick off a positive
    /// delay, never below zero, and an infinite delay stays where it is.
    fn tick_pickup_delay(&mut self) {
        if self.pickup_delay > 0 && !self.has_infinite_pickup_delay() {
            self.pickup_delay -= 1;
        }
    }
    /// `ItemEntity.tick`'s lifetime discard: `age >= 6000`, on the server only.
    /// A client keeps the entity until the server's removal packet arrives.
    pub fn expired(&self, server: bool) -> bool {
        server && self.age >= 6000
    }
    fn has_infinite_pickup_delay(&self) -> bool {
        self.pickup_delay == i64::from(i16::MAX) || self.pickup_delay == i64::from(u32::MAX)
    }
    /// `ItemEntity.isMergable` at `age`: a stack below its size whose pickup
    /// delay isn't infinite, before its lifetime ends.
    fn mergeable(&self, age: i32, max_stack: u32) -> bool {
        !self.has_infinite_pickup_delay()
            && age != i16::MIN as i32
            && age < 6000
            && self.stack.count < max_stack
    }
}

/// `LavaCauldronBlock.getEntityInsideCollisionShape`: the cauldron's solid
/// shape plus its contents (12 pixels wide, from 4 through 15 pixels high).
/// In particular, the rim and feet count too, but air above the contents does not.
/// No cell is read when `near` (the box's [`crate::block_contact::contacts_around`])
/// holds no lava cauldron.
pub(crate) fn lava_cauldron_contacts(
    world: &World,
    facts: &BlockFacts,
    bounds: Aabb,
    near: u16,
) -> usize {
    use horizon_items::blocks::contact::LAVA_CAULDRON;
    if near & LAVA_CAULDRON == 0 {
        return 0;
    }
    let mut contacts = 0;
    let (lo, hi) = crate::block_contact::cells(bounds, f64::from(1e-5_f32));
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                if facts.contact(world.block(x, y, z)) & LAVA_CAULDRON == 0 {
                    continue;
                }
                if touches_lava_cauldron(BlockPos::new(x, y, z), bounds, Vec3::ZERO) {
                    contacts += 1;
                }
            }
        }
    }
    contacts
}

/// Whether `bounds` contacts the inside shape of the lava cauldron at
/// `(x, y, z)`: `LavaCauldronBlock.getEntityInsideCollisionShape`, the
/// cauldron's solid shape plus its contents (12 pixels wide, from 4 through
/// 15 pixels high). In particular, the rim and feet count too, but air above
/// the contents does not.
pub(crate) fn lava_cauldron_contact(bounds: Aabb, x: i32, y: i32, z: i32) -> bool {
    touches_lava_cauldron(BlockPos::new(x, y, z), bounds, Vec3::ZERO)
}

/// `Entity.checkInsideBlocks` for a vehicle's move. The first effects pass
/// walks the recorded move axis by axis; the second uses old to current.
pub fn swept_lava_cauldrons(
    world: &World,
    facts: &BlockFacts,
    bounds: impl Fn(Vec3) -> Aabb + Copy,
    from: Vec3,
    to: Vec3,
    original: Option<Vec3>,
) -> usize {
    if from == to {
        return lava_cauldron_contacts(
            world,
            facts,
            bounds(to),
            crate::block_contact::contacts_around(world, facts, bounds(to)),
        );
    }
    use horizon_items::blocks::contact::LAVA_CAULDRON;
    let mut hits = 0;
    crate::falling_block::inside_blocks(bounds, from, to, original, |p, _, start, end| {
        let inside = facts.contact(world.block(p.x, p.y, p.z)) & LAVA_CAULDRON != 0
            && touches_lava_cauldron(p, bounds(start), end.subtract(start));
        hits += usize::from(inside);
        inside
    });
    hits
}

/// `Entity.collidedWithShapeMovingFrom` for a lava cauldron reached by the
/// block walk. Only enumeration deflates the box, not this shape test.
pub fn touches_lava_cauldron(at: BlockPos, bounds: Aabb, delta: Vec3) -> bool {
    use horizon_core::geometry::ShapeOp;
    static SHAPE: std::sync::LazyLock<VoxelShape> = std::sync::LazyLock::new(|| {
        let cuboid = |x0, y0, z0, x1, y1, z1| {
            VoxelShape::from_box(Aabb::new(
                Vec3::new(x0 / 16.0, y0 / 16.0, z0 / 16.0),
                Vec3::new(x1 / 16.0, y1 / 16.0, z1 / 16.0),
            ))
            .expect("valid cauldron box")
        };
        let mut solid = VoxelShape::block();
        // AbstractCauldronBlock.SHAPE: the openings under its feet
        // and its hollow centre are cut out of the unit block.
        for hole in [
            cuboid(0.0, 0.0, 4.0, 16.0, 3.0, 12.0),
            cuboid(4.0, 0.0, 0.0, 12.0, 3.0, 16.0),
            cuboid(2.0, 0.0, 2.0, 14.0, 3.0, 14.0),
            cuboid(2.0, 4.0, 2.0, 14.0, 16.0, 14.0),
        ] {
            solid = solid
                .join(&hole, ShapeOp::ONLY_FIRST)
                .expect("valid cauldron cutout");
        }
        solid
            .join(&cuboid(2.0, 4.0, 2.0, 14.0, 15.0, 14.0), ShapeOp::OR)
            .expect("valid filled cauldron")
    });
    let local = bounds.move_by(Vec3::new(
        -f64::from(at.x),
        -f64::from(at.y),
        -f64::from(at.z),
    ));
    local.collided_along_vector(delta, SHAPE.boxes())
}
/// `ExperienceOrbRenderer.submit`'s billboard before its 0.3 scale, in the
/// order of its four `vertex` calls (bottom left, bottom right, top right, top
/// left). The quad is a whole block tall about the orb's centre and hangs a
/// quarter of it below.
pub const ORB_QUAD: [[f32; 2]; 4] = [[-0.5, -0.25], [0.5, -0.25], [0.5, 0.75], [-0.5, 0.75]];
/// `poseStack.scale(0.3F, 0.3F, 0.3F)`.
pub const ORB_QUAD_SCALE: f32 = 0.3;
static NEXT_ORB_SECTION_ORDER: AtomicU64 = AtomicU64::new(1);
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
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
/// An orb's `Entity.move` this tick, for the fall bookkeeping its caller
/// finishes (the long-move cast, `checkFallDamage`'s HIT_GROUND).
#[derive(Clone, Copy, Debug)]
pub struct OrbMove {
    /// A canceled Entity.move has no checkFallDamage, even on a grounded orb.
    pub skipped: bool,
    pub from: Vec3,
    pub moved: Vec3,
    /// `Entity.isInWater` from this tick's fluid step.
    pub in_water: bool,
    /// A bubble column the orb is inside reset its fall after the move
    /// (`Entity.onInsideBubbleColumn`).
    pub reset_fall: bool,
    /// `LavaCauldronBlock.entityInside` queued `CLEAR_FREEZE`.
    pub clear_freeze: bool,
}
impl ExperienceOrb {
    /// A fresh orb (`new ExperienceOrb(level, pos, motion, value)`): full
    /// health, no age, fall or followed player, not yet ticked.
    pub fn new(id: u32, position: Vec3, velocity: Vec3, value: i32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            id,
            position,
            previous: position,
            velocity,
            value,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            no_gravity: false,
            following: None,
            first_tick: true,
            fall_distance: 0.0,
            fire_ticks: 0,
            size_answer: None,
        }
    }
    /// `PersistentEntitySectionManager.Callback.onMove` appends to the new section.
    pub fn set_position(&mut self, position: Vec3) {
        if self.join.is_joined()
            && SectionPos::containing(self.position) != SectionPos::containing(position)
        {
            self.enter_section();
        }
        self.position = position;
    }

    fn enter_section(&mut self) {
        self.section_order = NEXT_ORB_SECTION_ORDER.fetch_add(1, Ordering::Relaxed);
    }

    /// `ExperienceOrb.hurtServer`: the damage comes off the health as an
    /// `int`; an orb at 0 or below is discarded. True when it is gone.
    pub fn hurt(&mut self, damage: f32) -> bool {
        self.health = (self.health as f32 - damage) as i32;
        self.health <= 0
    }
    /// Vanilla `[width, height, eye_height]` (`EntityType.EXPERIENCE_ORB`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.5_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// The box of an orb whose `position` (the bottom of the box) is `at`.
    pub fn box_at(at: Vec3) -> Aabb {
        let h = 0.25;
        Aabb::new(
            Vec3::new(at.x - h, at.y, at.z - h),
            Vec3::new(at.x + h, at.y + 0.5, at.z + h),
        )
    }
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        let at = self.position;
        Aabb::new(
            Vec3::new(at.x - h, at.y, at.z - h),
            Vec3::new(at.x + h, at.y + f64::from(height), at.z + h),
        )
    }
    /// `ExperienceOrb.unstuckIfPossible`, which the orb's constructor runs as
    /// `if (!level.noCollision(box)) unstuckIfPossible(box.getSize())`: the free
    /// spot nearest the box's centre, searched in a cube of the box's size
    /// around it. `None` when the box is already free (the orb then keeps its
    /// exact position) or when nothing free is that close. `shape(p)` is the
    /// block's collision shape at `p`, in world coordinates.
    pub fn unstuck(
        at: Vec3,
        border: &BorderBounds,
        mut shape: impl FnMut(BlockPos) -> Option<VoxelShape>,
    ) -> Option<Vec3> {
        let bounds = Self::box_at(at);
        let size = bounds.average_size();
        let lo = bounds.min_position();
        let cells = |v: f64| (v - 1.0e-7).floor_i32() - 1..=(v + 1.0e-7).floor_i32() + 1;
        // noCollision(box): a block shape reaching into it leaves the orb stuck.
        let mut stuck = false;
        'cells: for x in cells(lo.x) {
            for y in cells(lo.y) {
                for z in cells(lo.z) {
                    if shape(BlockPos::new(x, y, z))
                        .is_some_and(|s| s.boxes().iter().any(|b| b.intersects(bounds)))
                    {
                        stuck = true;
                        break 'cells;
                    }
                }
            }
        }
        if !stuck {
            return None;
        }
        // `AABB.ofSize(center, size, size, size)`: where the box's centre may
        // go, a cube of the box's mean size around its centre.
        let allowed = Aabb::of_size(bounds.center(), Vec3::new(size, size, size));
        find_free_position(allowed, bounds.center(), bounds.size(), border, shape)
            .map(|p| p.subtract(Vec3::new(0.0, bounds.size().y / 2.0, 0.0)))
    }
    /// `ExperienceOrb.canMerge(orb, id, value)` for an orb that is not removed:
    /// the same value and ids a multiple of 40 apart.
    pub fn can_merge(&self, id: u32, value: i32) -> bool {
        self.value == value && (self.id as i32).wrapping_sub(id as i32) % 40 == 0
    }
    /// The experience one pickup gives: `playerTouch` gives only a positive
    /// remainder, so an orb of value 0 or below gives none. Mods see this too.
    pub fn points(&self) -> u32 {
        self.value.max(0) as u32
    }
    /// ExperienceOrb.getExperienceValue: the largest orb size not above `value`.
    pub fn split(value: u32) -> u32 {
        [2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1]
            .into_iter()
            .find(|&v| value >= v)
            .unwrap_or(1)
    }
    /// ExperienceOrb.getIcon
    pub fn icon(&self) -> u32 {
        match self.value {
            2477.. => 10,
            1237.. => 9,
            617.. => 8,
            307.. => 7,
            149.. => 6,
            73.. => 5,
            37.. => 4,
            17.. => 3,
            7.. => 2,
            3.. => 1,
            _ => 0,
        }
    }
    /// `Entity.getLightProbePosition`: the block an entity is lit from is the
    /// one its eye is in. An orb's box is half a block, so its eye is
    /// `0.5 * 0.85` above its feet (`EntityDimensions.defaultEyeHeight`).
    pub fn light_probe_y(&self) -> f64 {
        self.position.y + self.eye_height()
    }
    /// `ExperienceOrbRenderer.getBlockLightLevel` over `EntityRenderer`'s
    /// packing: the level's block light raised by 7 and clamped, the sky
    /// light unchanged. `light` is the level's packed light.
    pub fn render_light(&self, light: i32) -> u32 {
        let block = ((light & 15) + 7).clamp(0, 15);
        let sky = light >> 4;
        (u32::try_from(sky).unwrap_or(0) * 16) | ((u32::try_from(block).unwrap_or(15) * 16) << 8)
    }
    /// `ExperienceOrb.setUnderwaterMovement`: buoyancy and drag before moving.
    fn set_underwater_movement(&mut self) {
        // Vanilla widens float constants before applying double arithmetic.
        self.velocity = Vec3::new(
            self.velocity.x * f64::from(0.99_f32),
            (self.velocity.y + f64::from(5.0e-4_f32)).min(f64::from(0.06_f32)),
            self.velocity.z * f64::from(0.99_f32),
        );
    }
    pub fn tick(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: &mut dyn FnMut([f64; 3], f32),
    ) -> bool {
        let (stays, _) = self.tick_among(
            world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            on_sound,
            &[],
        );
        stays
    }
    /// [`Self::tick`], its move also stopped by `entities`: the boxes of the
    /// entities that `canBeCollidedWith` it (`EntityGetter.getEntityCollisions`).
    /// Also gives the move it made, whose fall bookkeeping the caller finishes.
    pub fn tick_among(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: &mut dyn FnMut([f64; 3], f32),
        entities: &[Aabb],
    ) -> (bool, OrbMove) {
        let mut world = world;
        self.tick_among_inner(
            &mut world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            Some(on_sound),
            entities,
            None,
            &mut |_, _| false,
        )
    }

    /// `ExperienceOrb.tick` as in `tick_among`, consulting the hook at
    /// each actual hurt. A silent orb has no sound callback or pitch draw.
    pub fn tick_among_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        entities: &[Aabb],
        blocks: Option<&BoundMovementProperties>,
        invulnerable: &mut dyn FnMut(&mut World, &str) -> bool,
    ) -> (bool, OrbMove) {
        self.tick_among_inner(
            &mut world,
            facts,
            collision,
            player,
            server,
            next_float,
            border,
            fluids,
            context,
            on_sound,
            entities,
            blocks,
            &mut |world, damage| invulnerable(world, damage),
        )
    }

    fn tick_among_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
        player: Option<[f64; 3]>,
        server: bool,
        next_float: &mut dyn FnMut() -> f32,
        border: Option<&BorderGeometry>,
        fluids: &crate::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        entities: &[Aabb],
        blocks: Option<&BoundMovementProperties>,
        invulnerable: &mut dyn FnMut(&mut W, &str) -> bool,
    ) -> (bool, OrbMove) {
        // `ExperienceOrb.tick`'s client prologue: on a client the orb's first
        // tick only clears `firstTick` — no fluids, gravity, move or age. The
        // server takes the full tick (which clears the flag as well).
        if !server && self.first_tick {
            self.first_tick = false;
            return (
                true,
                OrbMove {
                    skipped: true,
                    from: self.position,
                    moved: Vec3::ZERO,
                    in_water: false,
                    reset_fall: false,
                    clear_freeze: false,
                },
            );
        }
        self.first_tick = false;
        self.ticks += 1;
        self.previous = self.position;
        // `Entity.baseTick`'s fluid step, whose `updateFluidOnEyes` answer the
        // water branch below reads: the orb's eye, not its feet, decides.
        let (eye_in_water, in_water, in_lava) = self.update_fluids(world, fluids, context);
        // `Entity.baseTick`'s fire step, right after the fluid step: an orb is
        // not fire immune, so each 20th tick of a burn hurts it for 1 (out of
        // lava; `isInLava` is false on the first tick), unless it refuses
        // `on_fire` (`ExperienceOrb.hurtServer`'s `isInvulnerableToBase`: an
        // `Invulnerable` orb keeps its health). The client only
        // `clearFire`s (`min(0, ticks)`). A burn that empties its health discards it.
        let mut burnt_out = false;
        if !server {
            self.fire_ticks = self.fire_ticks.min(0);
        } else {
            if self.fire_ticks > 0 {
                if self.fire_ticks % 20 == 0 && !(in_lava && self.ticks > 1) {
                    burnt_out = !invulnerable(world, "minecraft:on_fire") && self.hurt(1.0);
                }
                self.fire_ticks -= 1;
            }
            // `Entity.move` ends in `applyEffectsFromBlocks`, which puts an
            // orb that is not on fire at `-getFireImmuneTicks()`, 0.
            self.fire_ticks = self.fire_ticks.max(0);
        }
        let block = world.block(
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        );
        let bounds = self.bounds();
        let mut scene = SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        // `boolean colliding = !level.noCollision(getBoundingBox())`: an orb
        // inside blocks takes no gravity until it is pushed out below.
        let colliding = !crate::collisions::no_collision_empty(&mut scene, bounds);
        // ExperienceOrb.tick: `isEyeInFluid(FluidTags.WATER)` floats the orb,
        // so an orb whose eye dips into the surface floats with its feet
        // still in the air block above it.
        if eye_in_water {
            self.set_underwater_movement();
        } else if !colliding {
            self.velocity.y -= self.get_gravity();
        }
        if facts.get(block).fluid == Fluid::Lava {
            // ExperienceOrb.tick: lava throws the orb back out.
            self.velocity = Vec3::new(
                f64::from((next_float() - next_float()) * 0.2),
                f64::from(0.2f32),
                f64::from((next_float() - next_float()) * 0.2),
            );
        }
        if let Some(p) = player {
            let d = [
                (p[0] - self.position.x) / 8.0,
                (p[1] - self.position.y) / 8.0,
                (p[2] - self.position.z) / 8.0,
            ];
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let power = 1.0 - length;
            if power > 0.0 && length > 1e-6 {
                let power = power * power;
                self.velocity = Vec3::new(
                    self.velocity.x + d[0] / length * power * 0.1,
                    self.velocity.y + d[1] / length * power * 0.1,
                    self.velocity.z + d[2] / length * power * 0.1,
                );
            }
        }
        if player.is_none() && server && colliding {
            // `followingPlayer == null && !level().isClientSide() && colliding`: an orb that would still
            // be stuck at its next position gets
            // `Entity.moveTowardsClosestSpace`, a nudge towards the nearest
            // free side of its block.
            if !crate::collisions::no_collision_empty(&mut scene, bounds.move_by(self.velocity)) {
                let speed = next_float() * 0.2 + 0.1;
                self.move_towards_closest_space(world, facts, speed);
            }
        }
        // `double fallSpeed = getDeltaMovement().y`, taken after the stuck
        // push and before the move.
        let wanted = self.velocity;
        // The orb's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = crate::move_gate::armed(
            context,
            self.id,
            "minecraft:experience_orb",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        let wanted = gate.delta();
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` it (a boat, a shulker) stop the orb too.
        let border = border.map(|b| (b, [self.position.x, self.position.z]));
        let mut collisions = crate::collisions::EntityCollisions {
            blocks: scene,
            entities,
            border,
        };
        let moved = crate::move_gate::entities_resolve(
            &mut gate,
            &mut collisions,
            bounds,
            wanted,
            0.0,
            self.on_ground,
        )
        .unwrap_or(Vec3::ZERO);
        let from = self.position;
        self.set_position(Vec3::new(
            self.position.x + moved.x,
            self.position.y + moved.y,
            self.position.z + moved.z,
        ));
        if !gate.skipped()
            && (wanted.y != 0.0
                || context.side() == horizon_world::native_load_context::LoopSide::Server)
        {
            self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
            check_body_support(
                &mut collisions.blocks,
                self.position,
                self.bounds(),
                self.on_ground,
                Some(moved),
                None,
                &mut self.support,
            );
        }
        // Entity.move's restituteMovementAfterCollisions, an orb's bounciness
        // 0: each collided axis's velocity is zeroed — x and z by Mth.equal's
        // 1.0E-5, y exactly.
        if (wanted.x - moved.x).abs() >= 1.0e-5 {
            self.velocity.x = 0.0;
        }
        if (wanted.z - moved.z).abs() >= 1.0e-5 {
            self.velocity.z = 0.0;
        }
        if moved.y != wanted.y {
            self.velocity.y = 0.0;
        }
        // ExperienceOrb.tick applies block effects after moving, before drag: a bubble
        // column lifts or drags the orb. `applyEffectsFromBlocks` walks the move's
        // axis-ordered path, the lava contact's walk, so a column the orb leaves this tick
        // still counts and one beside its path does not; one it is inside resets its fall
        // after the move counted it (the caller's `OrbMove::reset_fall`).
        let mut reset_fall = false;
        let mut velocity = self.velocity;
        let dims = crate::pose::Dimensions::from_array(self.dims());
        orb_inside_blocks(
            dims,
            self.previous,
            self.position,
            wanted,
            |p, _, _, precise| {
                // A bubble column's inside shape is the whole block: reaching it is inside it
                // (and counts it), but `BubbleColumnBlock.entityInside` pushes only on a precise
                // visit.
                let Some(column) =
                    crate::motion::bubble_column_at_fluids(world, fluids, facts, collision, p)
                else {
                    return false;
                };
                if precise {
                    reset_fall |= column.push(&mut velocity);
                }
                true
            },
        );
        self.velocity = velocity;
        let (discarded, clear_freeze) = if server && !burnt_out {
            self.apply_lava_contact_damage_inner(
                world,
                fluids,
                wanted,
                next_float,
                on_sound,
                invulnerable,
            )
        } else {
            (false, false)
        };
        // `float friction = getAirDrag()` (0.98F), the ground's block
        // friction multiplied in as a float, widened once for the scale.
        let mut friction = 0.98_f32;
        if self.on_ground {
            let below = body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.999_999,
            );
            let kind = "minecraft:experience_orb";
            friction *= block_friction(context, self.id, kind, world, facts, below);
        }
        let friction = f64::from(friction);
        // The drag scales every axis by the same friction, the ground's
        // block friction included.
        self.velocity = Vec3::new(
            self.velocity.x * friction,
            self.velocity.y * friction,
            self.velocity.z * friction,
        );
        // `if (verticalCollisionBelow && fallSpeed < -getGravity())`: the
        // landing bounce is 0.4 of the pre-move speed, not a fixed
        // restitution.
        if self.on_ground && wanted.y < -0.03 {
            self.velocity.y = -wanted.y * 0.4;
        }
        self.age += 1;
        let step = OrbMove {
            skipped: gate.skipped(),
            from,
            moved,
            in_water,
            reset_fall,
            clear_freeze,
        };
        (!discarded && !burnt_out && self.age < 6000, step)
    }
    /// `LavaCauldronBlock.entityInside` and `LavaFluid.entityInside` ->
    /// `Entity.lavaHurt`: four damage on the
    /// server, through the orb's existing hurt/discard policy, playing the generic
    /// burn sound (`minecraft:entity.generic.burn`, volume 0.4, pitch 2.0 + random * 0.4)
    /// on each hurt contact. This is separate from the lava impulse at the start of the tick.
    pub fn apply_lava_contact_damage(
        &mut self,
        world: &World,
        fluids: &crate::motion::FluidResources,
        wanted: Vec3,
        next_float: &mut dyn FnMut() -> f32,
        on_sound: &mut dyn FnMut([f64; 3], f32),
    ) -> bool {
        let mut world = world;
        self.apply_lava_contact_damage_inner(
            &mut world,
            fluids,
            wanted,
            next_float,
            Some(on_sound),
            &mut |_, _| false,
        )
        .0
    }

    /// Returns whether the orb was discarded and whether to clear freeze.
    fn apply_lava_contact_damage_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        fluids: &crate::motion::FluidResources,
        wanted: Vec3,
        next_float: &mut dyn FnMut() -> f32,
        mut on_sound: Option<&mut dyn FnMut([f64; 3], f32)>,
        invulnerable: &mut dyn FnMut(&mut W, &str) -> bool,
    ) -> (bool, bool) {
        let dims = crate::pose::Dimensions::from_array(self.dims());
        let (contacts, cauldron) =
            orb_lava_contacts(dims, self.previous, self.position, wanted, |p| {
                let state = world.block(p.x, p.y, p.z);
                if Some(state) == fluids.lava_cauldron {
                    return Some(OrbLava::Cauldron);
                }
                let fluid = fluids.fluid(state);
                if !fluid
                    .kind()
                    .same_family(horizon_world::fluid::FluidKind::Lava)
                {
                    return None;
                }
                let above = fluids.fluid(world.block(p.x, p.y + 1, p.z));
                Some(OrbLava::Fluid(if fluid.kind().same_family(above.kind()) {
                    1.0
                } else {
                    f64::from(fluid.own_height())
                }))
            });
        // `LavaCauldronBlock.entityInside`: ignition precedes even a refused
        // hurt. No fluid impulse, current or fall-distance change.
        if cauldron {
            self.fire_ticks = self.fire_ticks.max(300);
        }
        for _ in 0..contacts {
            // Entity.lavaHurt: the burn sound (and its pitch draw) only for a
            // hurt `hurtServer` took; an Invulnerable orb's refusal makes none.
            if invulnerable(world, "minecraft:lava") {
                continue;
            }
            let dead = self.hurt(4.0);
            if let Some(play) = &mut on_sound {
                let pitch = 2.0 + next_float() * 0.4;
                play([self.position.x, self.position.y, self.position.z], pitch);
            }
            if dead {
                return (true, cauldron);
            }
        }
        (false, cauldron)
    }
    /// `Entity.moveTowardsClosestSpace` from the middle of the orb's box:
    /// towards the nearest side of its block (north, south, west, east or
    /// up) without a full collision cube, at `speed` (the orb's own
    /// random, `nextFloat() * 0.2 + 0.1`).
    fn move_towards_closest_space(&mut self, world: &World, facts: &BlockFacts, speed: f32) {
        self.velocity = towards_closest_space(
            self.position,
            self.bounds(),
            self.velocity,
            world,
            facts,
            speed,
        );
    }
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
/// Player experience (Player.giveExperiencePoints / getXpNeededForNextLevel).
#[derive(Clone, Copy, Debug, Default)]
pub struct Experience {
    pub level: i32,
    pub progress: f32,
    pub total: i32,
    pub score: i32,
}
impl Experience {
    /// `Player.getBaseExperienceReward`: keep-inventory and spectators drop none.
    pub fn death_reward(&self, keep: bool) -> u32 {
        if keep {
            0
        } else {
            self.level.wrapping_mul(7).clamp(0, 100) as u32
        }
    }
    /// `ServerPlayer.restoreFrom`: only keep-inventory and spectators keep XP and the score.
    pub fn respawn(&mut self, keep: bool) {
        if !keep {
            *self = Self::default();
        }
    }
    /// `Player.getXpNeededForNextLevel`, wrapping as Java's `int` does for
    /// a level a command or a mod set out of range.
    pub fn needed(level: i32) -> i32 {
        if level >= 30 {
            (level - 30).wrapping_mul(9).wrapping_add(112)
        } else if level >= 15 {
            (level - 15).wrapping_mul(5).wrapping_add(37)
        } else {
            level.wrapping_mul(2).wrapping_add(7)
        }
    }
    /// The first half of `Player.giveExperiencePoints`: the points go to the
    /// bar and the total, and the levels they cross follow one at a time.
    pub fn add_points(&mut self, points: i32) {
        self.score = self.score.wrapping_add(points);
        self.progress += points as f32 / Self::needed(self.level) as f32;
        self.total = self.total.saturating_add(points).max(0);
    }
    /// The change `Player.giveExperienceLevels` makes: below level 0 the level,
    /// the progress and the total are 0.
    pub fn add_levels(&mut self, levels: i32) {
        self.level = self.level.saturating_add(levels);
        if self.level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total = 0;
        }
    }
}

/// A player's `Entity.tickCount` and `Player.lastLevelUpTime`. This state belongs
/// to the player entity, not the level or the server's clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct LevelUpSound {
    ticks: i32,
    last: i32,
}

impl LevelUpSound {
    /// `Entity.commonTick`: called once for this player, including spectators.
    pub fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
    }

    /// `Player.giveExperienceLevels`: return the sound's volume and start its
    /// cooldown when a positive change lands on a fifth level.
    pub fn give_levels(&mut self, amount: i32, level: i32) -> Option<f32> {
        if amount > 0 && level % 5 == 0 && (self.last as f32) < self.ticks as f32 - 100.0 {
            self.last = self.ticks;
            Some((if level > 30 { 1.0 } else { level as f32 / 30.0 }) * 0.75)
        } else {
            None
        }
    }
}
#[cfg(test)]
mod level_up_sound {
    use super::LevelUpSound;
    #[test]
    fn players_have_independent_ages_and_cooldowns() {
        let mut a = LevelUpSound::default();
        let mut b = LevelUpSound::default();
        for _ in 0..100 {
            a.tick();
            b.tick();
        }
        assert_eq!(a.give_levels(1, 5), None);
        a.tick();
        b.tick();
        assert_eq!(a.give_levels(1, 5), Some(0.125));
        assert_eq!(b.give_levels(1, 10), Some(0.25));
        assert_eq!(a.give_levels(1, 10), None);
        for _ in 0..100 {
            a.tick();
        }
        assert_eq!(a.give_levels(1, 30), None);
        a.tick();
        assert_eq!(a.give_levels(1, 30), Some(0.75));
        let mut respawned = LevelUpSound::default();
        assert_eq!(respawned.give_levels(1, 35), None);
        for _ in 0..101 {
            respawned.tick();
        }
        assert_eq!(respawned.give_levels(-1, 35), None);
        assert_eq!(respawned.give_levels(1, 34), None);
        assert_eq!(respawned.give_levels(1, 35), Some(0.75));
    }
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
impl Painting {
    /// Vanilla `[width, height, eye_height]` (`EntityType.PAINTING`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.5_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    pub fn step(&self) -> [i32; 3] {
        [[0, 0, 1], [-1, 0, 0], [0, 0, -1], [1, 0, 0]][usize::from(self.facing & 3)]
    }
    /// Direction.getCounterClockWise (the painting's left as it faces out).
    pub fn left(&self) -> [i32; 3] {
        [[1, 0, 0], [0, 0, 1], [-1, 0, 0], [0, 0, -1]][usize::from(self.facing & 3)]
    }
    /// Painting.calculateBoundingBox: (min, max), or the `entity_size` answer's
    /// box centered on the painting when a listener changed its size.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let s = self.step().map(f64::from);
        let l = self.left().map(f64::from);
        let off = |n: i32| if n % 2 == 0 { 0.5 } else { 0.0 };
        let (h, v) = (off(self.width), off(self.height));
        let c = [
            f64::from(self.pos[0]) + 0.5 - s[0] * 0.46875 + l[0] * h,
            f64::from(self.pos[1]) + 0.5 + v,
            f64::from(self.pos[2]) + 0.5 - s[2] * 0.46875 + l[2] * h,
        ];
        let [w, height, _] = self.dims();
        let vanilla = self.vanilla_dims();
        if w != vanilla[0] || height != vanilla[1] {
            let size = [f64::from(w), f64::from(height), f64::from(w)];
            return (
                std::array::from_fn(|i| c[i] - size[i] / 2.0),
                std::array::from_fn(|i| c[i] + size[i] / 2.0),
            );
        }
        let along_x = s[0] != 0.0;
        let size = [
            if along_x {
                0.0625
            } else {
                f64::from(self.width)
            },
            f64::from(self.height),
            if along_x {
                f64::from(self.width)
            } else {
                0.0625
            },
        ];
        (
            std::array::from_fn(|i| c[i] - size[i] / 2.0),
            std::array::from_fn(|i| c[i] + size[i] / 2.0),
        )
    }
}
/// The `DyeColor` ordinal of a colour name (`DyeColor.byName`), white when
/// the name is unknown.
pub fn dye_index(name: &str) -> u8 {
    crate::mobs::render::DYE_NAMES
        .iter()
        .position(|n| *n == name)
        .unwrap_or(0) as u8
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
impl Cushion {
    /// Vanilla `[width, height, eye_height]`.
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [1.0_f32, 0.25_f32, 0.25_f32 * 0.85_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// `Entity.makeBoundingBox`: x and z half a block out, y to y + 0.25, or the
    /// `entity_size` answer while it holds.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let [w, h, _] = self.dims();
        let half = f64::from(w) / 2.0;
        let p = self.position;
        (
            [p.x - half, p.y, p.z - half],
            [p.x + half, p.y + f64::from(h), p.z + half],
        )
    }
    /// The `DyeColor` name of the cushion.
    pub fn color_name(&self) -> &'static str {
        crate::mobs::render::DYE_NAMES[usize::from(self.color.min(15))]
    }
    /// `Cushion.getCushionItemStackWithData`: the matching coloured item.
    pub fn item(&self) -> String {
        format!("minecraft:{}_cushion", self.color_name())
    }
    /// `Cushion.getCushionItemStackWithData`: the coloured item with
    /// `DataComponents.CUSTOM_NAME` from `getCustomName`, as the item frame
    /// beside it does.
    pub fn item_stack_with_data(&self) -> ItemStack {
        let mut stack = ItemStack::new(&self.item(), 1);
        if let Some(name) = &self.custom_name {
            stack.data_mut().custom_name = Some(name.clone());
        }
        stack
    }
    /// `Cushion.interact`'s seat: the vehicle's PASSENGER attachment
    /// `(0, 0.25, 0)` less the player's `(0, 0.6, 0)`.
    pub fn seat(&self) -> Vec3 {
        Vec3::new(self.position.x, self.position.y - 0.35, self.position.z)
    }
    /// `Entity.getDismountLocationForPassenger`: on top of the cushion.
    pub fn dismount(&self) -> Vec3 {
        Vec3::new(self.position.x, self.position.y + 0.25, self.position.z)
    }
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
impl ItemFrame {
    /// Vanilla `[width, height, eye_height]` (`EntityType.ITEM_FRAME`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [0.5_f32, 0.5_f32, 0.0_f32]
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// `ItemFrame.setItem`: the adopted stack holds one item. The caller owns
    /// the old map association, sounds and neighbour updates.
    pub fn set_item(&mut self, item: Option<ItemStack>) {
        self.item = item.map(|stack| ItemStack { count: 1, ..stack });
    }
    pub fn step(&self) -> [i32; 3] {
        [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ][usize::from(self.facing.min(5))]
    }
    pub fn kind(&self) -> &'static str {
        if self.glow {
            "minecraft:glow_item_frame"
        } else {
            "minecraft:item_frame"
        }
    }
    /// `ItemFrame.createBoundingBox`: a framed map spans the whole block, or the
    /// `entity_size` answer's box centered on the frame when a listener changed its size.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let s = self.step().map(f64::from);
        let c: [f64; 3] = std::array::from_fn(|i| f64::from(self.pos[i]) + 0.5 - s[i] * 0.46875);
        let [w, height, _] = self.dims();
        let vanilla = self.vanilla_dims();
        if w != vanilla[0] || height != vanilla[1] {
            let size = [f64::from(w), f64::from(height), f64::from(w)];
            return (
                std::array::from_fn(|i| c[i] - size[i] / 2.0),
                std::array::from_fn(|i| c[i] + size[i] / 2.0),
            );
        }
        let map = self.item.as_ref().and_then(|item| item.data()?.map_id);
        let width = if map.is_some() { 1.0 } else { 0.75 };
        let size: [f64; 3] = std::array::from_fn(|i| if s[i] != 0.0 { 0.0625 } else { width });
        (
            std::array::from_fn(|i| c[i] - size[i] / 2.0),
            std::array::from_fn(|i| c[i] + size[i] / 2.0),
        )
    }
    /// `ItemFrame.getFrameItemStackWithData`: `getFrameItemStack` (a glow
    /// frame's own item), then `DataComponents.CUSTOM_NAME` from
    /// `getCustomName`.
    pub fn item_stack_with_data(&self) -> ItemStack {
        let mut item_stack = ItemStack::new(self.kind(), 1);
        if let Some(name) = &self.custom_name {
            item_stack.data_mut().custom_name = Some(name.clone());
        }
        item_stack
    }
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
    /// Last equipment seen by `collectEquipmentChanges`; not saved to NBT.
    pub enchantment_equipment: horizon_items::equipment::Equipment,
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
impl StandMedium {
    pub fn from_heights(water_height: f64, lava_height: f64) -> Self {
        if water_height > 0.0 {
            Self::Water
        } else if lava_height > 0.0 {
            Self::Lava {
                shallow: lava_height <= 0.4,
            }
        } else {
            Self::Air
        }
    }
}
/// Armor stands share LivingEntity's block/tag and trapdoor climb predicate.
struct StandClimbing<'a> {
    world: &'a World,
    position: BlockPos,
    fall_flying: bool,
}
impl horizon_world::climbing::ClimbingWorld for StandClimbing<'_> {
    type Error = std::convert::Infallible;
    fn is_spectator(&mut self) -> Result<bool, Self::Error> {
        Ok(false)
    }
    fn is_fall_flying(&mut self) -> Result<bool, Self::Error> {
        Ok(self.fall_flying)
    }
    fn block_position(&mut self) -> Result<BlockPos, Self::Error> {
        Ok(self.position)
    }
    fn in_block_state(&mut self) -> Result<horizon_world::registry::BlockStateId, Self::Error> {
        self.block_state(self.position)
    }
    fn block_state(
        &mut self,
        p: BlockPos,
    ) -> Result<horizon_world::registry::BlockStateId, Self::Error> {
        Ok(self.world.block(p.x, p.y, p.z))
    }
    fn set_last_climbable_position(&mut self, _: BlockPos) {}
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
#[cfg(test)]
impl ArmorStand {
    /// A whole travel for the unit tests, with no bubble column.
    pub(crate) fn tick(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        climbing: &horizon_world::climbing::ClimbingRegistry<'_>,
        in_water: bool,
        border: Option<&BorderGeometry>,
    ) {
        let context = crate::test_resources::server_loop_context();
        let medium = if in_water {
            StandMedium::Water
        } else {
            StandMedium::Air
        };
        if let Some(step) = self.tick_move(scene, facts, climbing, medium, border, &[], context) {
            let medium = if in_water {
                StandMedium::Water
            } else {
                StandMedium::Air
            };
            self.tick_settle(medium, step);
        }
        self.apply_honey_slide(scene.world, facts);
    }
}
impl ArmorStand {
    pub const SLOTS: [&'static str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];
    /// The `Pose` compound's keys.
    pub const POSE_KEYS: [&'static str; 6] =
        ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"];
    /// `ArmorStand.DEFAULT_*_POSE`.
    pub const DEFAULT_POSE: [[f32; 3]; 6] = [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [-10.0, 0.0, -10.0],
        [-15.0, 0.0, 10.0],
        [-1.0, 0.0, -1.0],
        [1.0, 0.0, 1.0],
    ];
    /// Where the renderer draws the stand `alpha` of the way through the tick
    /// (`EntityRenderer`'s `Mth.lerp(partialTick, xo, x)` and so on).
    pub fn render_position(&self, alpha: f64) -> Vec3 {
        self.previous.lerp(self.position, alpha)
    }
    /// `ArmorStand.getDimensionsMarker(false)`: the width, height and eye
    /// height of the box a stand has without the marker flag, which is the box
    /// a marker's light probe walks (`MARKER_DIMENSIONS` itself is empty, and
    /// `isBaby()` is `isSmall()`).
    pub fn probe_dimensions(&self) -> (f64, f64, f64) {
        if self.small {
            (0.25, 0.9875, 0.9875)
        } else {
            (0.5, 1.975, 1.7775)
        }
    }
    /// `ArmorStand.getLightProbePosition` as the cell the renderer reads
    /// (`BlockPos.containing` of the position it returns): a marker walks
    /// `BlockPos.betweenClosed` of its non-marker box at `position()` - it
    /// takes no partial tick - and returns the first cell whose brightness
    /// `max(block, sky)` is 15, else the brightest, ties going to the first
    /// cell walked; every other stand is lit from its eye
    /// (`Entity.getLightProbePosition` is `getEyePosition(partialTick)`).
    /// `light` is the level's packed light.
    pub fn light_probe(
        &self,
        partial: f64,
        mut light: impl FnMut(i32, i32, i32) -> u8,
    ) -> [i32; 3] {
        let (width, height, eye) = self.probe_dimensions();
        if !self.marker {
            let at = self.render_position(partial);
            return [at.x.floor_i32(), (at.y + eye).floor_i32(), at.z.floor_i32()];
        }
        let half = width / 2.0;
        let (lo_x, hi_x) = (
            (self.position.x - half).floor_i32(),
            (self.position.x + half).floor_i32(),
        );
        let (lo_z, hi_z) = (
            (self.position.z - half).floor_i32(),
            (self.position.z + half).floor_i32(),
        );
        let (lo_y, hi_y) = (
            self.position.y.floor_i32(),
            (self.position.y + height).floor_i32(),
        );
        // `BlockPos.betweenClosed` walks x fastest, then y, then z; the stand's
        // own cell is what it falls back to when the box is empty.
        let mut best = [
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        ];
        let mut brightest = i32::MIN;
        for cell_z in lo_z..=hi_z {
            for cell_y in lo_y..=hi_y {
                for cell_x in lo_x..=hi_x {
                    let level = light(cell_x, cell_y, cell_z);
                    let brightness = i32::from((level & 15).max(level >> 4));
                    if brightness == 15 {
                        return [cell_x, cell_y, cell_z];
                    }
                    if brightness > brightest {
                        brightest = brightness;
                        best = [cell_x, cell_y, cell_z];
                    }
                }
            }
        }
        best
    }
    /// `EntityRenderer.getPackedLightCoords` for the cell `light_probe` chose:
    /// the level's sky light over the cell's block light, at 15 block light
    /// while the stand `isOnFire`. `light` is the level's packed light.
    pub fn render_light(&self, light: u8) -> u32 {
        let block = if self.fire_ticks > 0 { 15 } else { light & 15 };
        (u32::from(light >> 4) * 16) | ((u32::from(block) * 16) << 8)
    }
    /// The body's yaw `alpha` of the way through the tick
    /// (`LivingEntityRenderer.solveBodyRot`: `Mth.rotLerp(partialTick,
    /// yBodyRotO, yBodyRot)`).
    pub fn render_yaw(&self, alpha: f32) -> f32 {
        self.previous_yaw + alpha * crate::camera::wrap_degrees(self.yaw - self.previous_yaw)
    }
    /// Whether `effect` (namespaced) is active on the stand.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effects.iter().any(|e| e.id == effect)
    }
    /// `LivingEntity.addEffect` for a stand, as `Mob::add_effect_with` stores
    /// it: `MobEffectInstance.update`'s rules for one already there, hidden
    /// weaker instances included. Returns whether the active instance or its
    /// flags changed. A stand's `canBeAffected` is the tag check the caller
    /// asks before this.
    pub fn add_effect_with(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        let incoming = crate::effects::EffectInstance::new(effect, ticks, amplifier)
            .with_flags(ambient, visible);
        self.add_effect_instance(effect, incoming)
    }
    /// [`ArmorStand::add_effect_with`] of an already resolved instance.
    pub fn add_effect_instance(
        &mut self,
        effect: &'static str,
        mut incoming: crate::effects::EffectInstance,
    ) -> bool {
        incoming.id = effect;
        let index = self.effects.iter().position(|e| e.id == effect);
        let mut active = if let Some(i) = index {
            let stored = &self.effects[i];
            let mut active = crate::effects::EffectInstance {
                id: stored.id,
                registry_index: stored.registry_index,
                duration: stored.duration,
                amplifier: stored.amplifier,
                ambient: false,
                visible: true,
                show_icon: stored.show_icon,
                client_blend: (false, false),
                hidden: None,
            };
            active.ambient = self.ambient_effects.contains(&effect);
            active.visible = !self.hidden_effects.contains(&effect);
            if let Some(i) = self.effect_chains.iter().position(|e| e.id == effect) {
                active.hidden = Some(Box::new(self.effect_chains.remove(i)));
            }
            active
        } else {
            incoming.clone()
        };
        let changed = index.is_none() || active.update(&incoming);
        if let Some(hidden) = active.hidden.take() {
            self.effect_chains.push(*hidden);
        }
        match index {
            Some(i) => self.effects[i] = crate::mobs::StoredEffect::from_instance(effect, &active),
            None => self
                .effects
                .push(crate::mobs::StoredEffect::from_instance(effect, &active)),
        }
        self.ambient_effects.retain(|h| *h != effect);
        if active.ambient {
            self.ambient_effects.push(effect);
        }
        self.hidden_effects.retain(|h| *h != effect);
        if !active.visible {
            self.hidden_effects.push(effect);
        }
        changed
    }
    /// Drops the effects `keep` refuses, with their hidden chains and flags:
    /// `LivingEntity.removeEffect` / `removeAllEffects` as the mob store does.
    pub fn retain_effects(
        &mut self,
        mut keep: impl FnMut(&crate::mobs::StoredEffect) -> bool,
    ) -> bool {
        let before = self.effects.len();
        self.effects.retain(|e| keep(e));
        let changed = self.effects.len() != before;
        if changed {
            let effects = &self.effects;
            self.effect_chains
                .retain(|e| effects.iter().any(|x| x.id == e.id));
            self.hidden_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
            self.ambient_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
        }
        changed
    }
    /// Whether `tick_effects` would change anything this tick: a finite
    /// effect counts down, a spent one (0, or a loaded negative other than
    /// -1) drops, and an infinite one still counts its hidden chain down.
    /// An infinite effect only wakes the stand for periodic work or a
    /// hidden chain that has time left to count down.
    pub fn effects_will_tick(&self) -> bool {
        fn chain_will_tick(effect: &crate::effects::EffectInstance) -> bool {
            (effect.duration != -1 && effect.duration != 0 && effect.duration != i32::MIN)
                || effect.hidden.as_deref().is_some_and(chain_will_tick)
        }
        self.effects.iter().any(|e| {
            e.duration != -1
                || match e.id {
                    "minecraft:regeneration" => {
                        self.health > 0.0
                            && self.age % 50i32.wrapping_shr(e.amplifier as u32).max(1) == 0
                    }
                    "minecraft:instant_health" => self.health > 0.0 && self.age >= 1,
                    "minecraft:absorption" => self.absorption_amount <= 0.0,
                    _ => {
                        e.registry_index.is_some()
                            && horizon_client_core::potions::is_mod_effect(e.id)
                    }
                }
                || self
                    .effect_chains
                    .iter()
                    .find(|h| h.id == e.id)
                    .is_some_and(chain_will_tick)
        })
    }
    /// `LivingEntity.tickEffects` for a stand, as `mobs::ai::tick_effects`
    /// runs it for a mob: each effect's periodic application first (with the
    /// duration it entered the tick with as the count, `age` for an infinite
    /// one), then the counting down with its hidden chain, a spent one
    /// promoting its hidden instance or dropping. `max_health` is the
    /// stand's `getMaxHealth()` for this tick (its live map's max health).
    ///
    /// Of the damaging periodic effects only the healing ones land on a
    /// stand: regeneration heals 1 and instant health heals `4 << amplifier`
    /// (a stand is not undead, so `HealOrHarmMobEffect` heals it). Poison,
    /// wither and instant damage ask `hurtServer` with magic or wither
    /// damage, which `ArmorStand.hurtServer` refuses — neither type is in
    /// `CAN_BREAK_ARMOR_STAND` or `ALWAYS_KILLS_ARMOR_STANDS` (nor the
    /// explosion, ignites or burns tags) — so they tick no damage here.
    pub fn tick_effects(&mut self, max_health: f32) {
        let max_health = max_health.max(0.0);
        for slot in 0..self.effects.len() {
            let effect = self.effects[slot].id;
            let amplifier = self.effects[slot].amplifier;
            // `hasRemainingDuration`: infinite (-1) or positive. Anything
            // else (0, or a loaded negative such as i32::MIN) ticks nothing
            // (not even the hidden chain) and the retain below drops it;
            // decrementing it would wrap MIN to MAX.
            let duration = self.effects[slot].duration;
            if duration != -1 && duration <= 0 {
                continue;
            }
            let infinite = duration == -1;
            let count = if infinite {
                self.age
            } else {
                self.effects[slot].duration
            };
            let interval = |base: i32| base.wrapping_shr(amplifier as u32).max(1);
            // AbsorptionMobEffect.applyEffectTick (asked on every tick):
            // false once the absorption is used up, so tickServer drops the
            // effect before it counts down (its hidden chain goes with it).
            let mut expired = false;
            match effect {
                // RegenerationMobEffect.applyEffectTick: heals 1.
                "minecraft:regeneration" if count % interval(50) == 0 && self.health > 0.0 => {
                    self.health = (self.health + 1.0).clamp(0.0, max_health);
                }
                // InstantenousMobEffect: a healing instant applies on every
                // tick it has time left, as the mob tick applies it.
                "minecraft:instant_health" if count >= 1 && self.health > 0.0 => {
                    let heal = 4i32.wrapping_shl(amplifier as u32).max(0) as f32;
                    self.health = (self.health + heal).clamp(0.0, max_health);
                }
                "minecraft:absorption" if self.absorption_amount <= 0.0 => {
                    expired = true;
                }
                _ => {}
            }
            if expired {
                self.effects[slot].duration = 0;
                continue;
            }
            if let Some(hidden) = self.effect_chains.iter_mut().find(|e| e.id == effect) {
                hidden.tick_down();
            }
            if duration > 0 {
                self.effects[slot].duration -= 1;
            }
            if self.effects[slot].duration == 0
                && let Some(chain) = self.effect_chains.iter().position(|e| e.id == effect)
            {
                let mut hidden = self.effect_chains.remove(chain);
                self.effects[slot] = crate::mobs::StoredEffect::from_instance(effect, &hidden);
                self.ambient_effects.retain(|e| *e != effect);
                if hidden.ambient {
                    self.ambient_effects.push(effect);
                }
                self.hidden_effects.retain(|e| *e != effect);
                if !hidden.visible {
                    self.hidden_effects.push(effect);
                }
                if let Some(next) = hidden.hidden.take() {
                    self.effect_chains.push(*next);
                }
            }
        }
        self.retain_effects(|e| e.duration > 0 || e.duration == -1);
    }
    /// A server's stand on its client, each tick:
    /// `setOldPosAndRot` (`ClientLevel.tickNonPassenger`), then the step of
    /// its `SteppedInterpolationHandler` (`step`: the position and yaw it is
    /// put at, when one is due). The yaw
    /// turns the short way and stays continuous, so a frame between ticks
    /// never spins it.
    pub fn interpolate(&mut self, step: Option<(Vec3, f32)>) {
        self.previous = self.position;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
        if let Some((at, yaw)) = step {
            self.position = at;
            self.yaw += crate::camera::wrap_degrees(yaw - self.yaw);
        }
    }
    /// Put there at once, with nothing to blend from
    /// (`Entity.snapTo`).
    pub fn snap(&mut self, at: Vec3, yaw: f32) {
        self.position = at;
        self.previous = at;
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.previous_pitch = self.pitch;
    }
    pub fn new(id: u32, position: Vec3, yaw: f32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            pitch: 0.0,
            join: Default::default(),
            fire_ticks: 0,
            health: 20.0,
            death_time: 0,
            hurt_time: 0,
            absorption_amount: 0.0,
            effects: Vec::new(),
            effect_chains: Vec::new(),
            hidden_effects: Vec::new(),
            ambient_effects: Vec::new(),
            air_supply: 300,
            fall_flying: false,
            fall_fly_ticks: 0,
            age: 0,
            effect_modifiers: Vec::new(),
            id,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            on_ground: false,
            yaw,
            previous_yaw: yaw,
            body_yaw: yaw,
            previous_body_yaw: yaw,
            head_yaw: yaw,
            previous_head_yaw: yaw,
            previous_pitch: 0.0,
            equipment: Default::default(),
            small: false,
            show_arms: false,
            no_base_plate: false,
            invisible: false,
            marker: false,
            scale: 1.0,
            no_gravity: false,
            no_physics: None,
            custom_name: None,
            name_visible: false,
            last_hit: i64::MIN / 2,
            pose: Self::DEFAULT_POSE,
            vehicle: None,
            disabled_slots: 0,
            enchantment_block: None,
            enchantment_fall_distance: 0.0,
            stuck: Vec3::ZERO,
            enchantment_equipment: Default::default(),
            live: Default::default(),
            first_tick: true,
            support: Default::default(),
            speed_instance: false,
            rest: None,
            sync_dirty: true,
            nameplate: Default::default(),
            powder_snow_walkable: false,
            size_answer: None,
        }
    }
    /// `ArmorStand.setYBodyRot` (26.4 `snapToYRot`): writes `yBodyRot`, `yBodyRotO`,
    /// `yHeadRot`, and `yHeadRotO` to `yaw`, leaving `yRot` itself untouched.
    pub fn set_body_yaw(&mut self, yaw: f32) {
        self.body_yaw = yaw;
        self.previous_body_yaw = yaw;
        self.head_yaw = yaw;
        self.previous_head_yaw = yaw;
    }
    /// `LivingEntity.addEffect` for a stand: the incoming instance updates
    /// the active one by vanilla's comparison, as in
    /// [`Self::add_effect_instance`].
    pub fn add_effect(
        &mut self,
        effect: &'static str,
        incoming: crate::effects::EffectInstance,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        self.add_effect_instance(effect, incoming)
    }
    /// The cells [`Self::on_pos_legacy`] answers one of, whatever `tall` says: the supporting
    /// block and the cell 0.2 below the feet in its column, or the cell the feet are in.
    pub fn on_pos_candidates(&self) -> ([BlockPos; 2], usize) {
        let y = (self.position.y - f64::from(0.2_f32)).floor_i32();
        match self.support.supporting_block {
            Some(p) => ([p, BlockPos::new(p.x, y, p.z)], 2),
            None => (
                [
                    BlockPos::new(self.position.x.floor_i32(), y, self.position.z.floor_i32()),
                    BlockPos::new(0, 0, 0),
                ],
                1,
            ),
        }
    }
    /// `Entity.getOnPos(0.2)` (`getOnPosLegacy`): the supporting block's
    /// column 0.2 below the feet, the supporting block itself when `tall`
    /// says it is a fence, wall or fence gate, else the cell 0.2 below.
    pub fn on_pos_legacy(&self, tall: impl Fn(BlockPos) -> bool) -> BlockPos {
        let y = (self.position.y - f64::from(0.2_f32)).floor_i32();
        match self.support.supporting_block {
            Some(p) if tall(p) => p,
            Some(p) => BlockPos::new(p.x, y, p.z),
            None => BlockPos::new(self.position.x.floor_i32(), y, self.position.z.floor_i32()),
        }
    }
    /// `EquipmentSlot.getFilterBit` of an `equipment` index (main hand, off
    /// hand, feet, legs, chest, head).
    fn filter_flag(slot: usize) -> u32 {
        [0, 5, 1, 2, 3, 4][slot]
    }
    /// `ArmorStand.isDisabled`: the slot is locked, or it is a hand and the
    /// stand has no arms.
    pub fn is_disabled(&self, slot: usize) -> bool {
        self.disabled_slots & (1 << Self::filter_flag(slot)) != 0 || (slot < 2 && !self.show_arms)
    }
    /// The `swapItem` locks: taking from a filled slot or putting into an
    /// empty one can each be disabled.
    pub fn swap_locked(&self, slot: usize) -> bool {
        let offset = if self.equipment[slot].is_some() {
            8
        } else {
            16
        };
        self.disabled_slots & (1 << (Self::filter_flag(slot) + offset)) != 0
    }
    pub fn environment_tick(
        &mut self,
        mut world: &World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> Option<&'static str> {
        self.environment_tick_inner(&mut world, facts, registry, |_, _| false)
    }
    /// As `environment_tick`, allowing the caller to decide each actual damage attempt.
    /// Whether a block clears the stand's freeze this tick through
    /// `applyEffectsFromBlocks`: a fire block applies `CLEAR_FREEZE` itself
    /// (`BaseFireBlock.entityInside`), whatever the stand's `Fire`, and lava's
    /// `LAVA_IGNITE` (`Entity.lavaIgnite`) reaches `igniteForTicks`, which calls
    /// `clearFreeze`. A marker or `NoGravity` stand has `noPhysics`, so no
    /// block reaches it.
    pub fn freeze_cleared_by_blocks(&self, world: &World, facts: &BlockFacts) -> bool {
        if self.no_physics.unwrap_or(self.marker || self.no_gravity) {
            return false;
        }
        let (lo, hi) = (self.bounds().min_position(), self.bounds().max_position());
        let lava = (lo.x.floor_i32()..=hi.x.floor_i32()).any(|x| {
            (lo.y.floor_i32()..hi.y.ceil() as i32).any(|y| {
                (lo.z.floor_i32()..=hi.z.floor_i32())
                    .any(|z| facts.get(world.block(x, y, z)).fluid == Fluid::Lava)
            })
        });
        let near = crate::block_contact::contacts_around(world, facts, self.bounds());
        lava || crate::motion::environment::fire_contact_gated(world, facts, self.bounds(), near)
            > 0.0
    }
    pub fn environment_tick_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> Option<&'static str> {
        self.environment_tick_inner(&mut world, facts, registry, |world, damage| {
            invulnerable(world, damage)
        })
    }
    fn environment_tick_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        mut invulnerable: impl FnMut(&mut W, &str) -> bool,
    ) -> Option<&'static str> {
        let (lo, hi) = (self.bounds().min_position(), self.bounds().max_position());
        // The damage type of the last hit that lowered its health.
        let mut hit_by = None;
        let mut water = false;
        let mut lava = false;
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..hi.y.ceil() as i32 {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    match facts.get(world.block(x, y, z)).fluid {
                        Fluid::Water => water = true,
                        Fluid::Lava => lava = true,
                        _ => {}
                    }
                }
            }
        }
        if water {
            self.fire_ticks = 0;
        }
        if self.fire_ticks > 0 {
            if self.fire_ticks % 20 == 0
                && !lava
                && !self.invisible
                && !self.marker
                && self.health > 0.5
                && !invulnerable(world, "minecraft:on_fire")
            {
                self.health -= 4.0;
                hit_by = Some("minecraft:on_fire");
            }
            self.fire_ticks -= 1;
        }
        // `applyEffectsFromBlocks` reaches a stand with physics only (a marker or
        // NoGravity stand has `noPhysics`), and none that `baseTick`'s burn just
        // broke (`isAffectedByBlocks` wants it not removed). Broken *this tick*
        // is the gate, not the standing health: a stand that entered the tick
        // already low (0.1, or dying at 0) is still affected, and fire contact
        // below can break it.
        let affected = !self.no_physics.unwrap_or(self.marker || self.no_gravity)
            && !(hit_by.is_some() && self.health <= 0.5);
        // The fire blocks the box (less 1e-5) is in, each visited once by
        // `Entity.checkInsideBlocks`.
        let fires = if affected {
            let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
            let (lo, hi) = (b.min_position(), b.max_position());
            let mut n = 0;
            for x in lo.x.floor_i32()..=hi.x.floor_i32() {
                for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                    for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                        let name = registry
                            .state(world.block(x, y, z))
                            .map(|s| s.name.as_str());
                        if matches!(name, Some("minecraft:fire" | "minecraft:soul_fire")) {
                            n += 1;
                        }
                    }
                }
            }
            n
        } else {
            0
        };
        if fires > 0 {
            // FIRE_IGNITE, `BaseFireBlock.fireIgnite`, once a tick however many
            // fire blocks: a negative `Fire` counts up by one; from 0 the stand
            // is lit for 8 seconds, every tick it stays in the fire, against
            // `baseTick`'s countdown.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.fire_ticks = self.fire_ticks.max(160);
            }
            // Then each fire block's `runAfter` `hurt(inFire)`: `ArmorStand.hurtServer`
            // refuses it for an invulnerable, invisible or marker stand;
            // IGNITES_ARMOR_STANDS takes 0.15 off a burning stand and lights one
            // that is not for 5 seconds (`igniteForSeconds(5)`).
            for _ in 0..fires {
                // `hurtServer` refuses a removed stand: one this tick's damage
                // broke stops here, a stand that entered the tick low does not.
                if (hit_by.is_some() && self.health <= 0.5)
                    || self.invisible
                    || self.marker
                    || invulnerable(world, "minecraft:in_fire")
                {
                    break;
                }
                if self.fire_ticks > 0 {
                    self.health -= 0.15;
                    hit_by = Some("minecraft:in_fire");
                } else {
                    self.fire_ticks = self.fire_ticks.max(100);
                }
            }
        }
        // LAVA_IGNITE after FIRE_IGNITE (`InsideBlockEffectType` order).
        if lava {
            self.fire_ticks = self.fire_ticks.max(300);
        }
        // Broken only by damage taken this tick (`ArmorStand.causeDamage`
        // at 0.5 or below): a stand already at low health when the tick
        // starts is not broken by merely existing at that health. The
        // damage type that ran its health out is what vanilla's
        // `brokenByAnything` receives as the `DamageSource`.
        hit_by.filter(|_| self.health <= 0.5)
    }
    /// `ArmorStand.canBeSeenByAnyone`: neither invisible nor a marker (dead or not, as vanilla
    /// asks nothing else), so targeting conditions such as a pufferfish's find it.
    pub fn can_be_seen_by_anyone(&self) -> bool {
        !self.invisible && !self.marker
    }
    /// Vanilla `[width, height, eye_height]` (`ArmorStand.getDefaultDimensions` scaled by `scale`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        if self.marker {
            return [0.0, 0.0, 0.0];
        }
        if self.small {
            [
                0.25_f32 * self.scale,
                0.9875_f32 * self.scale,
                0.9875_f32 * self.scale,
            ]
        } else {
            [
                0.5_f32 * self.scale,
                1.975_f32 * self.scale,
                1.7775_f32 * self.scale,
            ]
        }
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// EntityType.ARMOR_STAND dimensions (0.5 x 1.975F, half for small), times its scale
    /// (`LivingEntity.getDimensions`: `getDefaultDimensions(pose).scale(getScale())`); a
    /// marker's are empty (`ArmorStand.MARKER_DIMENSIONS`), its box a point.
    pub fn bounds(&self) -> Aabb {
        self.bounds_at(self.position)
    }
    /// [`ArmorStand::bounds`] with the stand at `p` (`makeBoundingBox(p)`).
    pub fn bounds_at(&self, p: Vec3) -> Aabb {
        if let Some([width, height, _]) = self
            .size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, self.vanilla_dims()))
        {
            let w = f64::from(width) / 2.0;
            return Aabb::new(
                Vec3::new(p.x - w, p.y, p.z - w),
                Vec3::new(p.x + w, p.y + f64::from(height), p.z + w),
            );
        }
        if self.marker {
            return Aabb::new(p, p);
        }
        let s = if self.small { 0.5 } else { 1.0 } * f64::from(self.scale);
        // EntityDimensions.makeBoundingBox adds the float height, widened
        // (halving it for the small stand is exact).
        let (w, h) = (0.25 * s, f64::from(1.975_f32) * s);
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + h, p.z + w),
        )
    }
    /// `getBbWidth` and `getBbHeight`: none for a marker, half for a small stand, times its
    /// `minecraft:scale` as `bounds` (a server's scaled stand draws, culls and tags at that size).
    pub fn box_size(&self) -> (f32, f32) {
        let [w, h, _] = self.dims();
        (w, h)
    }
    /// Leather boots on its feet: it walks on powder snow (`PowderSnowBlock.canEntityWalkOnPowderSnow`).
    fn feet_are_leather_boots(&self) -> bool {
        self.equipment[2]
            .as_ref()
            .is_some_and(|s| &*s.item == "minecraft:leather_boots")
    }
    /// What powder snow asks of the stand (`PowderSnowBlock.getCollisionShape`): its fall,
    /// which over 2.5 blocks lands it on the falling shape, leather boots, which walk on it,
    /// and the `powder_snow_walkable_mobs` tag membership a datapack can grant it.
    /// Without boots the stand keeps the position context's class for content shapes declared
    /// per entity class, as it collided before powder snow read its fall.
    fn powder_snow_subject(&self) -> crate::collisions::PowderSnowSubject<'static> {
        let leather_boots = self.feet_are_leather_boots();
        crate::collisions::PowderSnowSubject {
            fall_distance: self.enchantment_fall_distance,
            leather_boots,
            walkable_type: self.powder_snow_walkable,
            position_class: !leather_boots,
            ..Default::default()
        }
    }
    /// `LivingEntity.travel`'s dispatch for one tick, without moving: the
    /// clamped velocity shaped by the medium — fluid first (water and lava
    /// travel in fluid, never gliding), then fall-flying (a climbable
    /// travels as in air instead), then air. Pure: the caller gathers the
    /// entity colliders for [`ArmorStand::planned_move_velocity`] with the
    /// same shaping [`ArmorStand::tick_move_looking`] then moves by, so
    /// the glide is shaped once, never twice.
    fn shape_move(
        &self,
        world: &World,
        climbing: &horizon_world::climbing::ClimbingRegistry<'_>,
        medium: StandMedium,
    ) -> StandMove {
        let v = self.velocity;
        let clamped = Vec3::new(
            if v.x.abs() < 0.003 { 0.0 } else { v.x },
            if v.y.abs() < 0.003 { 0.0 } else { v.y },
            if v.z.abs() < 0.003 { 0.0 } else { v.z },
        );
        let mut wanted = clamped;
        let fall_flying = self.fall_flying;
        // LivingEntity.travelFallFlying: on a climbable the glide travels
        // as in air and stops (the flag clears after the move); off one,
        // the glide's own movement is this tick's move. In a fluid
        // `travelInFluid` has already taken the tick, climbable or not.
        let climbable = medium == StandMedium::Air
            && horizon_world::climbing::on_climbable(
                &mut StandClimbing {
                    world,
                    position: BlockPos::containing(self.position),
                    fall_flying,
                },
                climbing,
            )
            .unwrap_or(false);
        let gliding = fall_flying && medium == StandMedium::Air && !climbable;
        if gliding {
            wanted = crate::motion::fall_flying_movement(
                wanted,
                self.pitch,
                self.yaw,
                self.get_gravity(),
            );
        } else if climbable {
            // LivingEntity.handleOnClimbable; suppressing slide is Player-only.
            let limit = f64::from(0.15f32);
            wanted.x = wanted.x.clamp(-limit, limit);
            wanted.z = wanted.z.clamp(-limit, limit);
            if !wanted.y.is_nan() {
                wanted.y = wanted.y.max(-limit);
            }
        }
        StandMove {
            clamped,
            wanted,
            gliding,
            climbable,
        }
    }
    /// The delta this tick's travel moves by, before the move gate's mods
    /// and after a stuck block's scale — what `Entity.collide` expands the
    /// stand's box by to gather its colliders. A marker or NoGravity stand
    /// does not travel, so its planned move is nothing.
    pub fn planned_move_velocity(
        &self,
        world: &World,
        climbing: &horizon_world::climbing::ClimbingRegistry<'_>,
        medium: StandMedium,
    ) -> Vec3 {
        if self.marker || self.is_no_gravity() {
            return Vec3::ZERO;
        }
        let move_ = self.shape_move(world, climbing, medium);
        if self.stuck.length_squared() > 1.0e-7 {
            move_.wanted.multiply(self.stuck)
        } else {
            move_.wanted
        }
    }
    /// LivingEntity.travel (armor stands have no other movement): clamp tiny
    /// velocity components (`LivingEntity.aiStep`), move by the velocity (a
    /// landing stops the fall, `Block.updateEntityMovementAfterFallOn`, and a
    /// wall collision zeros that horizontal axis), let the blocks it is inside
    /// push it (`push`: a bubble column), then in water the 0.8 slowdown and
    /// `getFluidFallingAdjustedMovement`, in air gravity 0.08, ground/air
    /// horizontal drag (`friction * 0.91`), and the 0.98 vertical drag, so a
    /// stand at rest on the ground keeps -0.0784 as vanilla's.
    ///
    /// The game runs the fluid push first (`Entity::push_by_fluid`), then
    /// this up to the blocks' push, then the bubble column
    /// (`Entity::push_by_bubble_column`), then [`ArmorStand::tick_settle`].
    /// `entities` are the boxes `EntityGetter.getEntityCollisions` gives the
    /// stand (a living shulker, a boat, a happy ghast held still), which stop
    /// its move as blocks do. None: a marker or a stand with `NoGravity` does
    /// not travel.
    pub fn tick_move(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        climbing: &horizon_world::climbing::ClimbingRegistry<'_>,
        medium: StandMedium,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        context: &horizon_world::native_load_context::LoopContext,
    ) -> Option<StandStep> {
        self.tick_move_looking(
            scene,
            facts,
            climbing,
            medium,
            border,
            entities,
            context,
            &mut |_| {},
        )
    }
    /// [`ArmorStand::tick_move`], with `after_move` run where `Entity.move` calls
    /// `checkFallDamage`: after the move, before a collided axis loses its speed (and before
    /// the travel's drag and gravity), so a current it adds is treated as the mob's is.
    pub fn tick_move_looking(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        climbing: &horizon_world::climbing::ClimbingRegistry<'_>,
        medium: StandMedium,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        context: &horizon_world::native_load_context::LoopContext,
        after_move: &mut dyn FnMut(&mut Self),
    ) -> Option<StandStep> {
        use crate::entity_rules::EntityRules;
        self.previous = self.position;
        if self.marker {
            return None;
        }
        // The one shaping `LivingEntity.travel` dispatches on (fluid, then
        // fall-flying, then air): the same movement `planned_move_velocity`
        // gathered this tick's colliders for.
        let move_ = self.shape_move(scene.world, climbing, medium);
        let StandMove {
            clamped,
            wanted,
            gliding,
            climbable,
        } = move_;
        self.velocity = clamped;
        // ArmorStand.travel: no physics with NoGravity, the velocity stays.
        if self.is_no_gravity() {
            return None;
        }
        // `travelInFluid` reads `isFalling` before the move and any push;
        // `travelInAir` reads ground friction before the move.
        let falling = clamped.y <= 0.0;
        let friction = if medium == StandMedium::Air && self.on_ground {
            let below =
                BlockPos::containing(self.position.subtract(Vec3::new(0.0, 0.500_001, 0.0)));
            let kind = "minecraft:armor_stand";
            block_friction(context, self.id, kind, scene.world, facts, below)
        } else {
            1.0
        };
        let fall_flying = self.fall_flying;
        let on_climbable = |position| {
            horizon_world::climbing::on_climbable(
                &mut StandClimbing {
                    world: scene.world,
                    position: BlockPos::containing(position),
                    fall_flying,
                },
                climbing,
            )
            .unwrap_or(false)
        };
        if climbable {
            self.enchantment_fall_distance = 0.0;
        }
        // After the climb: powder snow reads the fall `handleOnClimbable` may have forgotten.
        scene.subject = Some(self.powder_snow_subject());
        let mut velocity = wanted;
        let mut horizontal_collision = false;
        // The stand's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = crate::move_gate::armed(
            context,
            self.id,
            "minecraft:armor_stand",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        // Entity.move: a block the stand is stuck in (cobweb, powder snow) scales this move
        // once and stops it.
        let stuck = self.stuck.length_squared() > 1.0e-7;
        let wanted = self.unstick(
            gate.delta(),
            horizon_world::entity_move::MoverType::SelfMovement,
        );
        if stuck {
            velocity = Vec3::ZERO;
        }
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` the stand stop it too.
        let moved = crate::move_gate::scene_resolve_in_border_with(
            &mut gate,
            SceneCollisions {
                world: scene.world,
                binding: scene.binding,
                subject: scene.subject,
            },
            self.bounds(),
            wanted,
            0.0,
            self.on_ground,
            border.map(|b| (b, [self.position.x, self.position.z])),
            entities,
        );
        if let Ok(moved) = moved {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
            self.on_ground = wanted.y < 0.0 && moved.y > wanted.y;
            // Entity.setOnGroundWithMovement: the block under the feet.
            self.ground_support(scene, wanted);
            self.velocity = velocity;
            after_move(self);
            velocity = self.velocity;
            if (wanted.x - moved.x).abs() >= f64::from(1.0e-5_f32) {
                horizontal_collision = true;
                velocity.x = 0.0;
            }
            if moved.y != wanted.y {
                velocity.y = 0.0;
            }
            if (wanted.z - moved.z).abs() >= f64::from(1.0e-5_f32) {
                horizontal_collision = true;
                velocity.z = 0.0;
            }
        }
        if !gliding
            && medium == StandMedium::Air
            && horizontal_collision
            && on_climbable(self.position)
        {
            velocity.y = 0.2;
        }
        self.velocity = velocity;
        if fall_flying && climbable {
            self.fall_flying = false;
        }
        Some(StandStep {
            falling,
            friction,
            gliding,
        })
    }
    /// `Entity.move(MoverType.SHULKER, delta)`: an opening shulker lid
    /// shoves the stand (one with physics) by `delta`. Blocks, the world
    /// border and `entities` (the boxes `getEntityCollisions` gives the stand)
    /// cut the move short, a move cut to almost nothing is not made, and an
    /// axis that hits something loses its speed
    /// (`restituteMovementAfterCollisions`: a stand does not bounce, so the
    /// speed becomes `-speed * 0`). The move sets `on_ground` and the block
    /// under the feet itself, as `Entity.move` does after any move: the
    /// stand's own travel this tick runs before the push when it joined
    /// before the shulker and after it when it joined after (the game's
    /// join-order split in `tick_world`), and either way the travel that
    /// follows a push starts from the ground state this move left. Left
    /// out: the block speed factor on the horizontal speed, the fall
    /// distance a push down through the air adds, and a slime or bed bounce.
    pub fn shove(
        &mut self,
        scene: SceneCollisions,
        delta: Vec3,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        mover: horizon_world::entity_move::MoverType,
        context: &horizon_world::native_load_context::LoopContext,
    ) {
        let mut scene = SceneCollisions {
            subject: Some(self.powder_snow_subject()),
            ..scene
        };
        // The lid's `Entity.move(mover, delta)` goes through the
        // move gate (arismoko/horizon#2414); PR 1a records the movement unchanged.
        let mut gate =
            crate::move_gate::armed(context, self.id, "minecraft:armor_stand", mover, delta);
        let delta = self.unstick(gate.delta(), mover);
        let Ok(moved) = crate::move_gate::scene_resolve_in_border_with(
            &mut gate,
            SceneCollisions {
                world: scene.world,
                binding: scene.binding,
                subject: scene.subject,
            },
            self.bounds(),
            delta,
            0.0,
            self.on_ground,
            border.map(|b| (b, [self.position.x, self.position.z])),
            entities,
        ) else {
            return;
        };
        let length = moved.length_squared();
        if length > 1.0e-7 || delta.length_squared() - length < 1.0e-7 {
            self.position = self.position.add_vector(moved);
        }
        // Mth.equal on x and z; y only when the push had a vertical part.
        if (delta.x - moved.x).abs() >= f64::from(1.0e-5_f32) {
            self.velocity.x = -self.velocity.x * 0.0;
        }
        if (delta.z - moved.z).abs() >= f64::from(1.0e-5_f32) {
            self.velocity.z = -self.velocity.z * 0.0;
        }
        let vertical = moved.y != delta.y;
        if vertical && delta.y != 0.0 {
            self.velocity.y = -self.velocity.y * 0.0;
        }
        self.on_ground = vertical && delta.y < 0.0;
        self.ground_support(&mut scene, moved);
    }
    /// `Entity.checkSupportingBlock` after a move by `movement`: the block
    /// under the feet while `on_ground`, none otherwise.
    fn ground_support(&mut self, scene: &mut SceneCollisions, movement: Vec3) {
        let context = horizon_world::collision_context::CollisionContext::for_entity(
            horizon_world::collision_context::CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: horizon_world::collision_context::EntityContextKind::Living,
                y: self.position.y,
                descending: false,
                main_hand: Some(horizon_world::collision_context::CollisionItem::EMPTY),
            },
            false,
        );
        let (position, bounds) = (self.position, self.bounds());
        let _ = self
            .support
            .check_support(self.on_ground, bounds, Some(movement), |area| {
                horizon_world::ground_support::find_supporting_block(
                    scene, context, position, area, 1_000_000,
                )
            });
    }
    /// `WebBlock` and `PowderSnowBlock.entityInside` -> `makeStuckInBlock` for the stand, a
    /// living entity, over `Entity.applyEffectsFromBlocks`' sweep of the tick's move (from
    /// `previous` to `position`, on the shared inside walk): a cobweb the move passes, or
    /// powder snow while the block at its feet is powder snow, sets the next move's
    /// [`ArmorStand::stuck`] and forgets the fall. A marker or `NoGravity` stand is not
    /// affected by blocks.
    pub fn stick_in_blocks(&mut self, world: &World, facts: &BlockFacts) {
        if self.marker || self.no_gravity {
            return;
        }
        let feet = BlockPos::containing(self.position);
        let feet_in_snow =
            &*facts.get(world.block(feet.x, feet.y, feet.z)).name == "minecraft:powder_snow";
        let movement = horizon_world::entity_move::MovementRecord {
            from: self.previous,
            to: self.position,
            original: None,
        };
        let mut walk = StandInside {
            stand: self,
            world,
            facts,
            feet_in_snow,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let mut effects = mod_api::InsideEffects::default();
        let _ = crate::block_contact::sweep_movements(
            &mut walk,
            &[movement],
            &mut visited,
            &mut effects,
        );
    }
    /// `Entity.move`: a stuck stand's move, whoever makes it, is scaled by the multiplier (not
    /// a piston's) and clears it, and the stand's speed with it.
    pub fn unstick(&mut self, delta: Vec3, mover: horizon_world::entity_move::MoverType) -> Vec3 {
        if self.stuck.length_squared() <= 1.0e-7 {
            return delta;
        }
        let scaled = if mover == horizon_world::entity_move::MoverType::Piston {
            delta
        } else {
            delta.multiply(self.stuck)
        };
        self.stuck = Vec3::ZERO;
        self.velocity = Vec3::ZERO;
        scaled
    }
    /// `HoneyBlock.entityInside`: side-slide movement after the stand's travel.
    /// `ArmorStand.hasPhysics` / `Entity.isAffectedByBlocks` exclude markers
    /// and NoGravity stands. Slide effects are separate from this movement.
    pub fn apply_honey_slide(&mut self, world: &World, facts: &BlockFacts) {
        let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
        if self.marker || self.no_gravity || self.on_ground || old_delta_y(self.velocity.y) >= -0.08
        {
            return;
        }
        // Entity.checkInsideBlocks: test the deflated body against block cells,
        // not their inset collision shape (the stand slides beside that shape).
        let bounds = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        let overlap = 0.4375 + if self.small { 0.125 } else { 0.25 };
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if &*facts.get(world.block(x, y, z)).name != "minecraft:honey_block"
                        || self.position.y > f64::from(y) + 0.9375 - 1.0e-7
                    {
                        continue;
                    }
                    let dx = (f64::from(x) + 0.5 - self.position.x).abs();
                    let dz = (f64::from(z) + 0.5 - self.position.z).abs();
                    if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
                        continue;
                    }
                    // HoneyBlock.doSlideMovement, including its float-widened
                    // getOldDeltaY/getNewDeltaY conversion around air travel.
                    let old = old_delta_y(self.velocity.y);
                    if old < -0.13 {
                        let factor = -0.05 / old;
                        self.velocity.x *= factor;
                        self.velocity.z *= factor;
                    }
                    self.velocity.y = (-0.05 - 0.08) * f64::from(0.98_f32);
                    self.enchantment_fall_distance = 0.0;
                    // The new oldDeltaY is -0.05, so another honey cell cannot slide again.
                    return;
                }
            }
        }
    }
    /// The rest of the stand's travel: the water slowdown, the lava slowdown
    /// and sink, or the air drag and gravity. The blocks' push (a bubble
    /// column) comes after this, as `LivingEntity.aiStep` applies the block
    /// effects after `travel`.
    pub fn tick_settle(&mut self, medium: StandMedium, step: StandStep) {
        use crate::entity_rules::EntityRules;
        let StandStep {
            falling,
            friction,
            gliding,
        } = step;
        let velocity = self.velocity;
        let gravity = self.get_gravity();
        self.velocity = if let StandMedium::Lava { shallow } = medium {
            // travelInLava: halve it (a shallow lava also slows the fall by
            // 0.8 with `getFluidFallingAdjustedMovement`), then sink by
            // gravity / 4.
            let (x, y, z) = if shallow {
                let y = velocity.y * f64::from(0.8f32);
                let sink = gravity / 16.0;
                let adjusted = if falling && (y - 0.005).abs() >= 0.003 && (y - sink).abs() < 0.003
                {
                    -0.003
                } else {
                    y - sink
                };
                (velocity.x * 0.5, adjusted, velocity.z * 0.5)
            } else {
                (velocity.x * 0.5, velocity.y * 0.5, velocity.z * 0.5)
            };
            Vec3::new(x, y - gravity / 4.0, z)
        } else if medium == StandMedium::Water {
            // travelInWater: slowDown 0.8, then `getFluidFallingAdjustedMovement`
            // with gravity / 16 (the stand is falling while its fall is not
            // already nearly stopped).
            let slow = f64::from(0.8f32);
            let y = velocity.y * slow;
            let sink = self.get_gravity() / 16.0;
            let adjusted = if falling && (y - 0.005).abs() >= 0.003 && (y - sink).abs() < 0.003 {
                -0.003
            } else {
                y - sink
            };
            Vec3::new(velocity.x * slow, adjusted, velocity.z * slow)
        } else if gliding {
            velocity
        } else {
            let drag = f64::from(friction * 0.91f32);
            Vec3::new(
                velocity.x * drag,
                (velocity.y - self.get_gravity()) * f64::from(0.98f32),
                velocity.z * drag,
            )
        };
    }
}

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
    }
}

#[cfg(test)]
mod fire_environment_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn ordinary_items_burn_but_native_netherite_resists_lava() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        if !v.root.join("items.json").exists() {
            return;
        }
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let defaults = horizon_world::item_defaults::read(&v.root).unwrap();
        let damage = crate::health::HealthResources::load(&v.root).unwrap();
        let can_hurt = |stack: &ItemStack, name: &str| {
            let default = defaults
                .entries()
                .get(stack.item.as_ref())
                .and_then(|components| components.get("minecraft:damage_resistant"));
            crate::item_damage::stack_can_be_hurt_by(default, &damage.damage, stack, name).unwrap()
        };
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let at = Vec3::new(20.5, 4.0, 20.5);
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:lava").unwrap(),
            )
            .unwrap();
        let make = |id: &str| dropped_item(at, ItemStack::new(id, 1));
        let mut protected = make("minecraft:oak_planks");
        let mut heard = Vec::new();
        let result = protected.environment_tick_with_hook(
            &mut world,
            facts,
            &can_hurt,
            false,
            |_, damage| {
                heard.push(damage.to_owned());
                damage == "minecraft:lava"
            },
        );
        assert_eq!(heard, ["minecraft:lava"]);
        assert!(result.alive && !result.lava_hurt);
        assert_eq!(protected.health, 5);
        assert!(
            protected.fire_ticks > 0,
            "immunity must not undo lava ignition"
        );
        let mut wood = make("minecraft:oak_planks");
        let mut metal = make("minecraft:netherite_ingot");
        let first = wood.environment_tick(&world, facts, &can_hurt, false);
        assert!(first.alive && first.lava_hurt);
        assert!(
            !first.should_play_lava_hurt_sound(1),
            "ordinary entry damage must not repeat the burn sound"
        );
        assert!(first.should_play_lava_hurt_sound(10));
        assert!(
            wood.fire_ticks > 0,
            "lava contact must ignite dropped items"
        );
        let last = wood.environment_tick(&world, facts, &can_hurt, false);
        assert!(
            !last.alive && last.lava_hurt,
            "lethal lava damage still emits burn sound"
        );
        assert!(
            last.should_play_lava_hurt_sound(2),
            "the lethal hit must always play the sound"
        );
        for _ in 0..40 {
            let (result, allocations) = horizon_threads::allocation_probe::measure(|| {
                metal.environment_tick(&world, facts, &can_hurt, false)
            });
            assert_eq!(
                allocations.calls, 0,
                "immune environmental tick: {allocations:?}"
            );
            assert!(result.alive && !result.lava_hurt);
            assert!(!result.should_play_lava_hurt_sound(10));
        }
        assert_eq!(metal.health, 5);
        assert_eq!(metal.fire_ticks, 0, "fire-resistant items must not ignite");
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:fire").unwrap(),
            )
            .unwrap();
        let mut burning = make("minecraft:oak_planks");
        let result = burning.environment_tick(&world, facts, &can_hurt, false);
        assert!(result.alive && !result.lava_hurt);
        assert!(burning.fire_ticks > 0);
        world
            .set(
                20,
                4,
                20,
                assets
                    .registry
                    .default_state("minecraft:soul_fire")
                    .unwrap(),
            )
            .unwrap();
        let mut soul = make("minecraft:oak_planks");
        soul.environment_tick(&world, facts, &can_hurt, false);
        assert_eq!(soul.health, 3);
        let mut stand = ArmorStand::new(2, at, 0.0);
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:lava").unwrap(),
            )
            .unwrap();
        for _ in 0..150 {
            assert!(
                stand
                    .environment_tick(&world, facts, assets.registry)
                    .is_none()
            );
        }
        assert_eq!(stand.health, 20.0, "lava does not hurt armor stands");
        // A stand the flames run out of health names the damage that did it.
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:air").unwrap(),
            )
            .unwrap();
        stand.health = 4.0;
        stand.fire_ticks = 20;
        let mut heard = Vec::new();
        assert_eq!(
            stand.environment_tick_with_hook(&mut world, facts, assets.registry, |_, damage| {
                heard.push(damage.to_owned());
                damage == "minecraft:on_fire"
            }),
            None
        );
        assert_eq!(heard, ["minecraft:on_fire"]);
        assert_eq!(stand.health, 4.0);
        assert_eq!(stand.fire_ticks, 19);
        stand.fire_ticks = 20;
        assert_eq!(
            stand.environment_tick(&world, facts, assets.registry),
            Some("minecraft:on_fire")
        );
        // A stand already at low health is still reached by fire blocks
        // (`isAffectedByBlocks` asks only not-removed): in air its low health
        // breaks nothing, in fire the contact damage does.
        stand.health = 0.1;
        stand.fire_ticks = 0;
        assert_eq!(stand.environment_tick(&world, facts, assets.registry), None);
        assert_eq!(stand.health, 0.1);
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:fire").unwrap(),
            )
            .unwrap();
        assert_eq!(
            stand.environment_tick(&world, facts, assets.registry),
            Some("minecraft:in_fire")
        );
        assert!(
            (stand.health + 0.05).abs() < 0.001,
            "in_fire took 0.15 off the low stand: {}",
            stand.health
        );
    }
}
#[cfg(test)]
mod destroyed_bundle_environment_tests {
    use super::*;

    /// `BundleItem.onDestroyed`: the lava that destroys a dropped bundle
    /// hands its stacks to the item tick (`ItemUtils.onContainerDestroyed`),
    /// and the bundle keeps none of them.
    #[test]
    #[ignore = "daily"]
    fn lava_that_destroys_a_bundle_spills_its_contents() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        if !v.root.join("items.json").exists() {
            return;
        }
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let defaults = horizon_world::item_defaults::read(&v.root).unwrap();
        let damage = crate::health::HealthResources::load(&v.root).unwrap();
        let can_hurt = |stack: &ItemStack, name: &str| {
            let default = defaults
                .entries()
                .get(stack.item.as_ref())
                .and_then(|components| components.get("minecraft:damage_resistant"));
            crate::item_damage::stack_can_be_hurt_by(default, &damage.damage, stack, name).unwrap()
        };
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let at = Vec3::new(20.5, 4.0, 20.5);
        world
            .set(
                20,
                4,
                20,
                assets.registry.default_state("minecraft:lava").unwrap(),
            )
            .unwrap();
        let mut stack = ItemStack::new("minecraft:bundle", 1);
        stack.data_mut().bundle_contents = vec![
            ItemStack::new("minecraft:stone", 3),
            ItemStack::new("minecraft:diamond", 1),
        ];
        let mut bundle = dropped_item(at, stack);
        // 5 health against 4 a tick: the first tick leaves 1 and nothing out.
        let first = bundle.environment_tick(&world, facts, &can_hurt, false);
        assert!(first.alive && first.spilled.is_empty());
        let second = bundle.environment_tick(&world, facts, &can_hurt, false);
        assert!(!second.alive);
        assert_eq!(
            second
                .spilled
                .iter()
                .map(|s| (&*s.item, s.count))
                .collect::<Vec<_>>(),
            [("minecraft:stone", 3), ("minecraft:diamond", 1)]
        );
        assert!(
            bundle
                .stack
                .data()
                .is_none_or(|d| d.bundle_contents.is_empty()),
            "the destroyed bundle keeps nothing inside"
        );
    }
}
#[cfg(test)]
mod armor_stand_render_tests {
    use super::*;

    /// A falling stand is drawn between last tick's position and this one's,
    /// so it slides down every frame instead of jumping once a tick (#4416).
    #[test]
    fn a_falling_stand_is_drawn_between_its_ticks() {
        let mut stand = ArmorStand::new(1, Vec3::new(0.5, 70.0, 0.5), 0.0);
        // A new stand has no move behind it.
        assert_eq!(stand.render_position(0.5), stand.position);
        let fall = |s: &ArmorStand| Some((Vec3::new(0.5, s.position.y - 1.0, 0.5), 0.0));
        stand.interpolate(fall(&stand));
        assert_eq!(stand.render_position(0.0).y, 70.0);
        assert_eq!(stand.render_position(0.25).y, 69.75);
        assert_eq!(stand.render_position(1.0).y, 69.0);
        stand.interpolate(fall(&stand));
        assert_eq!(stand.render_position(0.5).y, 68.5);
        // Landed: no step is due, so it stays put, and so does every frame.
        stand.interpolate(None);
        assert_eq!(stand.render_position(0.5).y, 68.0);
    }

    /// A turning stand's body turns between ticks too, the short way round.
    #[test]
    fn a_turning_stand_is_drawn_between_its_ticks() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 170.0);
        assert_eq!(stand.render_yaw(0.5), 170.0);
        // To -170 is 20 degrees on through 180, not 340 back through 0.
        stand.interpolate(Some((Vec3::ZERO, -170.0)));
        assert_eq!(stand.render_yaw(0.0), 170.0);
        assert_eq!(stand.render_yaw(0.5), 180.0);
        assert_eq!(stand.render_yaw(1.0), 190.0);
        stand.interpolate(None);
        assert_eq!(stand.render_yaw(0.5), 190.0);
    }

    /// A snap (a move too far to interpolate) leaves nothing to blend from.
    #[test]
    fn a_snapped_stand_is_drawn_where_it_landed() {
        let mut stand = ArmorStand::new(1, Vec3::new(0.5, 70.0, 0.5), 0.0);
        stand.interpolate(Some((Vec3::new(0.5, 69.0, 0.5), 0.0)));
        stand.snap(Vec3::new(200.5, 64.0, 0.5), 90.0);
        assert_eq!(stand.render_position(0.5), Vec3::new(200.5, 64.0, 0.5));
        assert_eq!(stand.render_yaw(0.5), 90.0);
    }
}
#[cfg(test)]
mod armor_stand_light_tests;
#[cfg(test)]
mod merge_tests {
    use super::*;

    fn item(id: &str, count: u32, x: f64, age: i32) -> ItemEntity {
        let at = Vec3::new(x, 64.0, 0.5);
        ItemEntity {
            id: 0,
            on_ground: true,
            age,
            ticks: age.max(0) as u32,
            ..dropped_item(at, ItemStack::new(id, count))
        }
    }
    fn max_stack(stack: &ItemStack) -> u32 {
        if &*stack.item == "minecraft:ender_pearl" {
            16
        } else {
            64
        }
    }
    /// Merges around `items[i]` as its tick would; returns the counts left.
    fn merge(items: &mut [ItemEntity], i: usize) -> Vec<Option<u32>> {
        let mut removed = vec![false; items.len()];
        let mut cells = ItemCells::new(items);
        merge_with_neighbours(items, &mut removed, &mut cells, i, true, &max_stack);
        items
            .iter()
            .zip(removed)
            .map(|(item, gone)| (!gone).then_some(item.stack.count))
            .collect()
    }

    #[test]
    fn merging_a_joined_batch_preserves_survivor_joins_and_order() {
        let mut items: crate::join_seq::JoinList<_> = [
            item("minecraft:sand", 3, 0.5, 41),
            item("minecraft:sand", 5, 1.2, 7),
            item("minecraft:gravel", 1, 8.0, 1),
        ]
        .into_iter()
        .collect();
        let joins: Vec<_> = items.iter().map(|item| item.join).collect();
        let mut removed = [false; 3];
        let mut cells = ItemCells::new(&items);
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &max_stack);
        let mut removed = removed.into_iter();
        items.retain(|_| !removed.next().unwrap());
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].stack.count, items[0].age), (8, 7));
        assert_eq!(&*items[1].stack.item, "minecraft:gravel");
        assert_eq!(items[1].stack.count, 1);
        assert_eq!(
            items.iter().map(|item| item.join).collect::<Vec<_>>(),
            joins[1..]
        );
    }

    #[test]
    fn the_smaller_stack_goes_into_the_larger() {
        let mut items = [
            item("minecraft:sand", 3, 0.5, 41),
            item("minecraft:sand", 5, 1.2, 7),
        ];
        assert_eq!(merge(&mut items, 0), [None, Some(8)]);
        // ItemEntity.merge keeps the younger age; the ticking item's is
        // still the one before its tick.
        assert_eq!(items[1].age, 7);
        let mut items = [
            item("minecraft:sand", 5, 0.5, 41),
            item("minecraft:sand", 3, 1.2, 7),
        ];
        assert_eq!(merge(&mut items, 0), [Some(8), None]);
        assert_eq!(items[0].age, 8, "age 7, plus the rest of this tick");
    }

    /// ItemEntity.merge uses signed room, including zero and negative transfers.
    #[test]
    fn overstacked_items_transfer_back_without_losing_merge_metadata() {
        for (counts, expected) in [([80, 10], [64, 26]), ([64, 26], [64, 26])] {
            let mut items = [
                item("minecraft:stone", counts[0], 0.5, 41),
                item("minecraft:stone", counts[1], 0.6, 7),
            ];
            for item in &mut items {
                item.stack.data_mut().set_other(
                    "minecraft:max_stack_size",
                    Some(horizon_core::nbt::Tag::Int(99)),
                );
            }
            let before = [items[0].stack.clone(), items[1].stack.clone()];
            items[1].pickup_delay = 30;
            let mut removed = [false; 2];
            let mut cells = ItemCells::new(&items);
            merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &|_| 99);
            assert_eq!([items[0].stack.count, items[1].stack.count], expected);
            assert_eq!(removed, [false, false]);
            assert_eq!(items[0].pickup_delay, 30);
            assert_eq!(items[0].age, 8, "younger age 7, then this tick ends");
            for (item, stack) in items.iter().zip(&before) {
                assert!(item.stack.same_item_same_components(stack));
            }
        }
    }

    #[test]
    fn items_merge_only_within_half_a_block_sideways() {
        // Boxes 0.25 wide grown by 0.5: centres closer than 0.75 meet.
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 1.24, 1),
        ];
        assert_eq!(merge(&mut items, 0), [None, Some(2)]);
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 1.26, 1),
        ];
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 0.5, 1),
        ];
        items[1].position.y += 0.3;
        assert_eq!(
            merge(&mut items, 0),
            [Some(1), Some(1)],
            "no vertical growth"
        );
    }

    #[test]
    fn different_or_full_stacks_stay_apart() {
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:gravel", 1, 0.5, 1),
        ];
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
        let mut items = [
            item("minecraft:sand", 60, 0.5, 1),
            item("minecraft:sand", 10, 0.5, 1),
        ];
        assert_eq!(
            merge(&mut items, 0),
            [Some(60), Some(10)],
            "70 is over a stack"
        );
        let mut items = [
            item("minecraft:ender_pearl", 10, 0.5, 1),
            item("minecraft:ender_pearl", 6, 0.5, 1),
        ];
        assert_eq!(merge(&mut items, 0), [Some(16), None]);
        let mut items = [
            item("minecraft:ender_pearl", 16, 0.5, 1),
            item("minecraft:ender_pearl", 1, 0.5, 1),
        ];
        assert_eq!(
            merge(&mut items, 0),
            [Some(16), Some(1)],
            "a full stack doesn't merge"
        );
    }

    #[test]
    fn unmergeable_items_are_skipped() {
        for delay in [i64::from(i16::MAX), i64::from(u32::MAX)] {
            let mut items = [
                item("minecraft:sand", 1, 0.5, 1),
                item("minecraft:sand", 1, 0.5, 1),
            ];
            items[1].pickup_delay = delay;
            assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
        }
        // At age 6000 the other item's lifetime is over; this one's tick
        // started at 5999, so it may still merge into a live item.
        let mut items = [
            item("minecraft:sand", 1, 0.5, 6000),
            item("minecraft:sand", 1, 0.5, 6000),
        ];
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
        items[1].age = 10;
        assert_eq!(merge(&mut items, 0), [None, Some(2)]);
        assert_eq!(items[1].age, 10);
    }

    #[test]
    fn a_stack_takes_its_neighbours_in_spawn_order_until_full() {
        let mut items = [
            item("minecraft:sand", 40, 0.5, 1),
            item("minecraft:sand", 20, 0.7, 1),
            item("minecraft:sand", 10, 0.3, 1),
            item("minecraft:sand", 3, 0.4, 1),
        ];
        // 40 + 20 = 60; 60 + 10 is over 64; then 3 more.
        assert_eq!(merge(&mut items, 0), [Some(63), None, Some(10), None]);
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 0.5, 1),
        ];
        items[1].pickup_delay = 30;
        assert_eq!(merge(&mut items, 0), [None, Some(2)]);
        assert_eq!(items[1].pickup_delay, 30, "the longer pickup delay stays");
    }

    /// `ItemEntity.tick`'s pickup delay countdown: one off a positive delay,
    /// never below zero, and the infinite sentinel stays.
    #[test]
    fn a_pickup_delay_counts_down_once_but_never_below_zero() {
        let mut it = item("minecraft:sand", 1, 0.5, 0);
        it.pickup_delay = 10;
        it.tick_pickup_delay();
        assert_eq!(it.pickup_delay, 9);
        it.pickup_delay = 1;
        it.tick_pickup_delay();
        assert_eq!(it.pickup_delay, 0);
        it.tick_pickup_delay();
        assert_eq!(it.pickup_delay, 0, "zero is not negative");
        it.pickup_delay = -1;
        it.tick_pickup_delay();
        assert_eq!(it.pickup_delay, -1, "a loaded negative delay stays");
        for infinite in [i64::from(i16::MAX), i64::from(u32::MAX)] {
            it.pickup_delay = infinite;
            it.tick_pickup_delay();
            assert_eq!(it.pickup_delay, infinite, "an infinite delay stays");
        }
    }

    /// `ItemEntity.tick` discards at `age >= 6000` on the server only; a
    /// client keeps the entity until the server removes it.
    #[test]
    fn only_the_server_discards_at_the_lifetime() {
        let mut it = item("minecraft:sand", 1, 0.5, 5999);
        assert!(!it.expired(true));
        assert!(!it.expired(false));
        it.age = 6000;
        assert!(it.expired(true));
        assert!(!it.expired(false), "a client does not age items out");
    }

    /// `ItemStack.isSameItemSameComponents`: a different damage value or
    /// component keeps two otherwise equal stacks apart, and so does a
    /// different owner target (`ItemEntity.tryToMerge`).
    #[test]
    fn equal_items_with_different_components_or_owners_stay_apart() {
        let mut items = [
            item("minecraft:stone", 1, 0.5, 1),
            item("minecraft:stone", 1, 0.5, 1),
        ];
        items[1].stack.damage = 1;
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
        let mut items = [
            item("minecraft:stone", 1, 0.5, 1),
            item("minecraft:stone", 1, 0.5, 1),
        ];
        items[1].target = Some([0, 0, 0, 1]);
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    }

    /// `ItemEntity.setFluidMovement`: water drag is `0.99F`, lava `0.95F`,
    /// and a vertical speed below `0.06F` gains `5.0E-4F`.
    #[test]
    fn fluid_movement_drags_and_lifts_below_the_threshold() {
        let mut it = item("minecraft:sand", 1, 0.5, 0);
        it.velocity = Vec3::new(1.0, 0.04, 1.0);
        it.set_fluid_movement(0.99_f32);
        assert_eq!(it.velocity.x, f64::from(0.99_f32));
        assert_eq!(it.velocity.z, f64::from(0.99_f32));
        assert_eq!(it.velocity.y, 0.04 + f64::from(5.0e-4_f32));
        it.velocity = Vec3::new(1.0, 0.06, 1.0);
        it.set_fluid_movement(0.95_f32);
        assert_eq!(it.velocity.y, 0.06, "at the threshold there is no lift");
        assert_eq!(it.velocity.x, f64::from(0.95_f32));
    }

    #[test]
    fn the_cells_follow_moves() {
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 5.5, 1),
        ];
        let mut removed = [false; 2];
        let mut cells = ItemCells::new(&items);
        let from = items[1].position;
        items[1].position.x = 0.9;
        cells.moved(1, from, items[1].position);
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &max_stack);
        assert_eq!(removed, [true, false]);
        assert_eq!(items[1].stack.count, 2);
    }
}

#[cfg(test)]
mod world_border_tests {
    use super::*;

    /// `Entity.move`'s last step, `getBlockSpeedFactor`: a dropped item sliding
    /// over soul sand or honey keeps 40% of the horizontal speed it keeps over
    /// stone, in the same tick. Skips quietly without the vanilla data (CI has none).
    #[test]
    #[ignore = "daily"]
    fn a_dropped_item_on_soul_sand_or_honey_is_slowed_by_the_move() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let (collision, motion) = (&v.collision, &v.motion);
        let mut after = Vec::new();
        // The tops of the blocks: stone 1, soul sand 7/8, honey 15/16.
        for (block, top) in [
            ("minecraft:stone", 4.0),
            ("minecraft:soul_sand", 3.875),
            ("minecraft:honey_block", 3.9375),
        ] {
            let mut world = World::test_scene(assets, render, 3).unwrap();
            let id = assets.registry.default_state(block).unwrap();
            for x in 18..=23 {
                for z in 19..=21 {
                    world.set(x, 3, z, id).unwrap();
                }
            }
            let mut item = super::honey_slide_tests::falling_item(19.5, top, 20.5, 0.2, 0.0, 0.0);
            item.on_ground = true;
            item.tick(
                &world,
                assets.registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                None,
                Some(&motion.blocks),
            );
            after.push(item.velocity.x);
        }
        let (stone, soul, honey) = (after[0], after[1], after[2]);
        assert!(stone > 0.0);
        assert!(
            (soul - stone * f64::from(0.4_f32)).abs() < 1.0e-9,
            "soul sand {soul} vs stone {stone}"
        );
        assert!(
            (honey - stone * f64::from(0.4_f32)).abs() < 1.0e-9,
            "honey {honey} vs stone {stone}"
        );
    }

    /// `Entity.collectColliders` (#7080): the world border's wall stops an
    /// item and an experience orb as it stops the player. A border of size
    /// 10 around (20, 20) has its east wall at x = 25; each body starts at
    /// x = 24 on the flat ground of the test scene, moving 1.5 east.
    #[test]
    #[ignore = "daily"]
    fn the_world_border_stops_items_and_experience_orbs() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let world = World::test_scene(assets, render, 3).unwrap();
        let border = BorderGeometry::new([20.0, 20.0], 10.0, 29_999_984).unwrap();
        for bordered in [false, true] {
            let border = bordered.then_some(&border);
            let mut item = super::honey_slide_tests::falling_item(24.0, 4.0, 20.5, 1.5, 0.0, 0.0);
            item.tick(
                &world,
                assets.registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                border,
                None,
            );
            let mut orb = ExperienceOrb {
                attachment_lifetime: Default::default(),
                fall_distance: 0.0,
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                no_gravity: false,
                id: 2,
                position: Vec3::new(24.0, 4.0, 20.5),
                previous: Vec3::new(24.0, 4.0, 20.5),
                velocity: Vec3::new(1.5, 0.0, 0.0),
                value: 1,
                age: 0,
                on_ground: true,
                support: Default::default(),
                count: 1,
                ticks: 0,
                health: 5,
                air: 300,
                following: None,
                first_tick: false,
                fire_ticks: 0,
                size_answer: None,
            };
            orb.tick(
                &world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                border,
                &fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
            );
            for (what, east) in [
                ("item", item.bounds().max_position().x),
                ("orb", orb.bounds().max_position().x),
            ] {
                if bordered {
                    assert!(
                        (east - 25.0).abs() < 1.0e-7,
                        "the {what} stops on the wall at x = 25, got {east}"
                    );
                } else {
                    assert!(east > 25.0, "no border: the {what} goes on, got {east}");
                }
            }
        }
    }
}

#[cfg(test)]
mod honey_slide_tests {
    use super::*;

    /// Gravity still stacks on idle ticks; waking every 4th tick zeroes Y on
    /// the ground (`ItemEntity.tick` with `onGround`).
    #[test]
    #[ignore = "daily"]
    fn a_resting_item_skips_move_three_of_four_ticks() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let stone = assets.registry.default_state("minecraft:stone").unwrap();
        for x in 19..=21 {
            for z in 19..=21 {
                world.set(x, 3, z, stone).unwrap();
            }
        }
        let at = Vec3::new(20.5, 4.0, 20.5);
        let mut item = falling_item(at.x, at.y, at.z, 0.0, 0.0, 0.0);
        item.on_ground = true;
        item.age = 0;
        item.ticks = 0;
        item.id = 0;
        let mut ys = Vec::new();
        for _ in 0..8 {
            item.tick(
                &world,
                assets.registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                None,
                None,
            );
            ys.push(item.velocity.y);
        }
        // Idle ticks keep gravity; the 4th tick's move hits the floor and
        // clears Y (vanilla's sequence for a resting item).
        assert_eq!(ys, vec![-0.04, -0.08, -0.12, 0.0, -0.04, -0.08, -0.12, 0.0]);
        assert_eq!(item.position.y, at.y);
    }

    /// #4558: idle ticks still run `BubbleColumnBlock.entityInside`, so lift
    /// builds and the next wake-up rises off the soul sand.
    #[test]
    #[ignore = "daily"]
    fn a_grounded_item_in_a_soul_sand_column_rises() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let soul = assets
            .registry
            .default_state("minecraft:soul_sand")
            .unwrap();
        let mut column = assets
            .registry
            .state(
                assets
                    .registry
                    .default_state("minecraft:bubble_column")
                    .unwrap(),
            )
            .unwrap()
            .clone();
        column.properties.insert("drag".into(), "false".into());
        let column = assets.registry.resolve(&column).unwrap();
        for x in 19..=21 {
            for z in 19..=21 {
                world.set(x, 3, z, soul).unwrap();
                for y in 4..=8 {
                    world.set(x, y, z, column).unwrap();
                }
            }
        }
        let at = Vec3::new(20.5, 4.0, 20.5);
        let mut item = falling_item(at.x, at.y, at.z, 0.0, 0.0, 0.0);
        item.on_ground = true;
        item.age = 0;
        item.id = 1;
        let before = item.position.y;
        for _ in 0..16 {
            item.tick(
                &world,
                assets.registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                None,
                None,
            );
        }
        assert!(
            item.position.y > before + 0.5,
            "expected rise from soul-sand column, y={} (was {})",
            item.position.y,
            before
        );
    }

    /// `Entity.sendBubbleColumnParticles` is for the top of a column only: an item
    /// inside the column shows nothing, one in its surface block shows the block.
    #[test]
    #[ignore = "daily"]
    fn an_item_at_the_top_of_a_bubble_column_is_at_its_surface() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let mut column = assets
            .registry
            .state(
                assets
                    .registry
                    .default_state("minecraft:bubble_column")
                    .unwrap(),
            )
            .unwrap()
            .clone();
        column.properties.insert("drag".into(), "false".into());
        let column = assets.registry.resolve(&column).unwrap();
        for y in 4..=8 {
            world.set(20, y, 20, column).unwrap();
        }
        let surfaces = |y: f64| {
            let item = falling_item(20.5, y, 20.5, 0.0, 0.0, 0.0);
            crate::motion::bubble_column_surfaces(
                &world,
                assets.registry,
                facts,
                collision,
                item.bounds(),
            )
        };
        assert_eq!(surfaces(8.2), vec![BlockPos::new(20, 8, 20)]);
        assert_eq!(surfaces(5.0), Vec::new());
        // Straddling the two top blocks, it is still at the top of one column.
        assert_eq!(surfaces(7.9), vec![BlockPos::new(20, 8, 20)]);
        assert_eq!(surfaces(9.0), Vec::new());
    }

    /// A water entry's splash draws from the item's own random: 62 steps of it
    /// (2 floats for the pitch, 6 bubbles of 3 doubles, 6 splashes of 2), and
    /// none on the first tick or while it stays in water.
    #[test]
    fn a_splash_advances_the_items_own_random_by_62() {
        let mut item = falling_item(0.5, 64.0, 0.5, 0.0, -0.5, 0.0);
        let mut expected = item.random.clone();
        for _ in 0..62 {
            expected.next_int();
        }
        let mut splashes = 0;
        item.water_entry(true, false, item.velocity, &mut |_| splashes += 1);
        assert!(splashes > 0);
        assert_eq!(item.random.state(), expected.state());
        let after = item.random.state();
        item.water_entry(true, false, item.velocity, &mut |_| {});
        assert_eq!(
            item.random.state(),
            after,
            "still in water: no second splash"
        );
        let mut first = falling_item(0.5, 64.0, 0.5, 0.0, -0.5, 0.0);
        let before = first.random.state();
        first.water_entry(true, true, first.velocity, &mut |_| {});
        assert_eq!(first.random.state(), before, "no splash on the first tick");
    }

    /// `bounds`' ordered fast path must agree with `Aabb::new`'s Java
    /// min/max bit for bit, signed zeros, infinities and NaNs included.
    #[test]
    fn bounds_match_aabb_new_bit_for_bit() {
        let bits = |b: Aabb| {
            let (lo, hi) = (b.min_position(), b.max_position());
            [
                lo.x.to_bits(),
                lo.y.to_bits(),
                lo.z.to_bits(),
                hi.x.to_bits(),
                hi.y.to_bits(),
                hi.z.to_bits(),
            ]
        };
        for position in [
            Vec3::new(0.5, 64.0, -0.5),
            Vec3::new(0.125, -0.0, -0.125),
            Vec3::new(-0.125, 0.0, 0.125),
            Vec3::new(f64::INFINITY, 1.0, f64::NEG_INFINITY),
            Vec3::new(f64::NAN, 1.0, 2.0),
            Vec3::new(1.0, f64::NAN, 2.0),
            Vec3::new(1.0, 2.0, f64::NAN),
            Vec3::new(1e300, -1e300, 0.0),
        ] {
            let mut item = falling_item(0.5, 64.0, 0.5, 0.0, 0.0, 0.0);
            item.position = position;
            let expected = Aabb::new(
                Vec3::new(position.x - 0.125, position.y, position.z - 0.125),
                Vec3::new(position.x + 0.125, position.y + 0.25, position.z + 0.125),
            );
            assert_eq!(bits(item.bounds()), bits(expected), "{position:?}");
        }
        // Effective sizes from an `entity_size` answer: ordered ones take
        // the fast path, the rest keep `Aabb::new`'s min/max (a negative
        // width swaps the corners under `new`).
        for size in [
            [0.5, 1.0, 0.2125],
            [0.0, 0.0, 0.2125],
            [-1.0, 0.25, 0.2125],
            [0.25, -0.5, 0.2125],
            [f32::NAN, 0.25, 0.2125],
            [0.25, f32::INFINITY, 0.2125],
        ] {
            let mut item = falling_item(0.5, 64.0, -0.5, 0.0, 0.0, 0.0);
            item.size_answer = Some(crate::pose::SizeAnswer {
                pose: mod_api::Pose::Standing,
                vanilla: item.vanilla_dims(),
                size: Some(size),
            });
            let (h, fh) = (f64::from(size[0]) / 2.0, f64::from(size[1]));
            let position = item.position;
            let expected = Aabb::new(
                Vec3::new(position.x - h, position.y, position.z - h),
                Vec3::new(position.x + h, position.y + fh, position.z + h),
            );
            assert_eq!(bits(item.bounds()), bits(expected), "{size:?}");
        }
    }

    pub(super) fn falling_item(x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64) -> ItemEntity {
        let at = Vec3::new(x, y, z);
        ItemEntity {
            velocity: Vec3::new(vx, vy, vz),
            age: 10,
            ticks: 10,
            ..dropped_item(at, ItemStack::new("minecraft:stone", 1))
        }
    }

    fn old_delta_y(dy: f64) -> f64 {
        dy / f64::from(0.98_f32) + 0.08
    }
    fn new_delta_y(dy: f64) -> f64 {
        (dy - 0.08) * f64::from(0.98_f32)
    }

    #[test]
    fn a_falling_item_beside_honey_slides_down() {
        // Item width 0.25: overlap 0.5625. Honey at (0, 10, 0); centre 0.5.
        // x = -0.0625 is against the west face (inset 1/16).
        let mut item = falling_item(-0.0625, 10.4, 0.5, 0.12, -0.20, 0.04);
        assert!(old_delta_y(-0.20) < -0.08);
        assert!(old_delta_y(-0.20) >= -0.13);
        item.honey_block_inside([0, 10, 0]);
        assert_eq!(item.velocity.x, 0.12);
        assert_eq!(item.velocity.z, 0.04);
        assert_eq!(item.velocity.y, new_delta_y(-0.05));
    }

    #[test]
    fn a_fast_fall_scales_the_horizontal_speed() {
        let mut item = falling_item(-0.0625, 10.4, 0.5, 0.2, -0.30, -0.1);
        let old = old_delta_y(-0.30);
        assert!(old < -0.13);
        item.honey_block_inside([0, 10, 0]);
        let factor = -0.05 / old;
        assert_eq!(item.velocity.x, 0.2 * factor);
        assert_eq!(item.velocity.z, -0.1 * factor);
        assert_eq!(item.velocity.y, new_delta_y(-0.05));
    }

    #[test]
    fn an_item_on_the_ground_or_on_top_does_not_slide() {
        let mut grounded = falling_item(-0.0625, 10.4, 0.5, 0.0, -0.20, 0.0);
        grounded.on_ground = true;
        grounded.honey_block_inside([0, 10, 0]);
        assert_eq!(grounded.velocity.y, -0.20);

        let mut on_top = falling_item(0.5, 10.9375, 0.5, 0.0, -0.20, 0.0);
        on_top.honey_block_inside([0, 10, 0]);
        assert_eq!(on_top.velocity.y, -0.20, "standing on the honey");
    }

    #[test]
    fn a_centred_or_slow_item_does_not_slide() {
        let mut centred = falling_item(0.5, 10.4, 0.5, 0.0, -0.20, 0.0);
        centred.honey_block_inside([0, 10, 0]);
        assert_eq!(centred.velocity.y, -0.20, "inside, not on a side");

        let mut slow = falling_item(-0.0625, 10.4, 0.5, 0.0, -0.04, 0.0);
        assert!(old_delta_y(-0.04) >= -0.08);
        slow.honey_block_inside([0, 10, 0]);
        assert_eq!(slow.velocity.y, -0.04);
    }
}

#[cfg(test)]
mod slime_bounce_tests {
    use super::honey_slide_tests::falling_item;
    use super::*;

    /// `Entity.restituteMovementAfterCollisions` reads the restitution of the block an item
    /// lands on (`getBlockBounciness`), 0.8 of it for an item: a bed's bounces it as slime's
    /// does (vanilla 26.3: an item dropped on a bed leaves it upward); stone's does not.
    #[test]
    #[ignore = "daily"]
    fn an_item_landing_on_a_bed_bounces() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
        let registry = assets.registry;
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let state = |name: &str, properties: &[(&str, &str)]| {
            let mut state = registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone();
            for (key, value) in properties {
                state.properties.insert((*key).into(), (*value).into());
            }
            registry.id(&state).unwrap()
        };
        let drop = |block| {
            let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
            world.chunks.insert(
                (1, 1),
                std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
            );
            world.set(20, 10, 20, block).unwrap();
            let mut item = falling_item(20.5, 11.0, 20.5, 0.0, -0.5, 0.0);
            item.tick(
                &world,
                registry,
                facts,
                collision,
                false,
                &fluids,
                &[],
                None,
                Some(&v.motion.blocks),
            );
            assert!(item.on_ground, "it landed");
            item.velocity.y
        };
        let bed = drop(state(
            "minecraft:red_bed",
            &[("part", "foot"), ("facing", "east")],
        ));
        assert!(bed > 0.0, "the bed bounces it: {bed}");
        let stone = drop(state("minecraft:stone", &[]));
        assert!(stone <= 0.0, "stone does not: {stone}");
    }

    /// `Entity.getOnPos` uses the reloadable wall tag, but fence gates
    /// keep the support's height by block class, even with no tags.
    #[test]
    #[ignore = "daily"]
    fn a_wall_removed_from_the_tag_no_longer_pins_the_step_height() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let registry = v.assets.registry;
        let file = horizon_world::registry::BlockTableFile::open(
            &v.root.join("movement-properties.nbt"),
            registry,
        )
        .unwrap();
        let properties = horizon_world::movement_properties::MovementProperties::from_table(
            file.table("movement").unwrap(),
        )
        .unwrap();
        let blocks = properties.bind(&Default::default()).unwrap();
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        let support = BlockPos::new(20, 3, 20);
        let feet = Vec3::new(20.5, 4.5, 20.5);
        for (block, y) in [
            ("minecraft:cobblestone_wall", 4),
            ("minecraft:oak_fence_gate", 3),
        ] {
            world
                .set(20, 3, 20, registry.default_state(block).unwrap())
                .unwrap();
            for offset in [0.2, 0.999_999] {
                let on = body_on_pos(&world, &v.facts, Some(&blocks), feet, Some(support), offset);
                assert_eq!(on.y, if offset > 0.5 { 3 } else { y }, "{block}");
            }
        }
    }

    /// `Entity.restituteMovementAfterCollisions`: a block in `minecraft:suppresses_bounce`
    /// gives no bounce, slime too when a datapack puts it there.
    #[test]
    #[ignore = "daily"]
    fn an_item_on_slime_in_suppresses_bounce_does_not_bounce() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
        let registry = assets.registry;
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let file = horizon_world::registry::BlockTableFile::open(
            &v.root.join("movement-properties.nbt"),
            registry,
        )
        .unwrap();
        let properties = horizon_world::movement_properties::MovementProperties::from_table(
            file.table("movement").unwrap(),
        )
        .unwrap();
        let blocks = properties
            .bind(&horizon_world::movement_properties::MovementTags {
                suppresses_bounce: ["minecraft:slime_block".to_owned()].into(),
                ..Default::default()
            })
            .unwrap();
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        let slime = registry.default_state("minecraft:slime_block").unwrap();
        world.set(20, 10, 20, slime).unwrap();
        let mut item = falling_item(20.5, 11.0, 20.5, 0.0, -0.5, 0.0);
        item.tick(
            &world,
            registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            None,
            Some(&blocks),
        );
        assert!(item.on_ground, "it landed");
        assert!(item.velocity.y <= 0.0, "no bounce: {}", item.velocity.y);
    }

    #[test]
    fn landing_on_slime_bounces_a_dropped_item_like_vanilla() {
        // Measured on a vanilla 26.3 server: an item falling at -0.6097 that
        // is stopped 0.4865 down leaves with 0.4950 / 0.98 after the bounce.
        let y = vertical_collision_velocity(-0.6097, -0.4865, ITEM_GRAVITY, true, true);
        assert!((y - 0.4950 / 0.98).abs() < 1e-3, "{y}");
        // A tiny landing: -0.0792 stopped after 0.06 gives 0.0862 (vanilla).
        let y = vertical_collision_velocity(-0.0792, -0.06, ITEM_GRAVITY, true, true);
        assert!((y - 0.0862).abs() < 1e-3, "{y}");
        assert_eq!(
            vertical_collision_velocity(-0.04, -0.01, ITEM_GRAVITY, true, true),
            0.0,
            "gravity alone is not a bounce"
        );
    }

    #[test]
    fn landing_on_stone_or_hitting_a_ceiling_zeros_y() {
        assert_eq!(
            vertical_collision_velocity(-1.0, -0.5, ITEM_GRAVITY, true, false),
            0.0
        );
        assert_eq!(
            vertical_collision_velocity(1.0, 0.5, ITEM_GRAVITY, false, true),
            0.0
        );
    }

    #[test]
    fn slime_step_on_drags_slow_vertical_speed_only() {
        let scale = slime_step_on_scale(0.0862).unwrap();
        assert!((scale - 0.41724).abs() < 1e-5);
        assert_eq!(slime_step_on_scale(0.1), None);
    }

    #[test]
    fn a_moving_piston_carrying_slime_still_counts_as_slime() {
        assert!(slime_support_name("minecraft:slime_block", None));
        assert!(slime_support_name(
            "minecraft:moving_piston",
            Some("minecraft:slime_block")
        ));
        assert!(slime_support_name(
            "minecraft:air",
            Some("minecraft:slime_block")
        ));
        assert!(!slime_support_name(
            "minecraft:moving_piston",
            Some("minecraft:stone")
        ));
        assert!(!slime_support_name("minecraft:stone", None));
        assert!(!slime_support_name(
            "minecraft:honey_block",
            Some("minecraft:honey_block")
        ));
    }

    fn grounded_item() -> ItemEntity {
        let at = Vec3::new(0.5, 2.0, 0.5);
        ItemEntity {
            on_ground: true,
            age: 10,
            ticks: 10,
            ..dropped_item(at, ItemStack::new("minecraft:stone", 1))
        }
    }

    #[test]
    fn a_piston_slime_bounce_launches_the_item_off_the_ground() {
        let mut item = grounded_item();
        item.piston_slime_bounce(Direction::Up);
        assert_eq!(item.velocity, Vec3::new(0.0, 1.0, 0.0));
        assert!(!item.on_ground);
        assert!(item.needs_sync);
        item.needs_sync = false;
        item.piston_slime_bounce(Direction::East);
        assert_eq!(item.velocity, Vec3::new(1.0, 1.0, 0.0));
        assert!(!item.on_ground);
        assert!(item.needs_sync);
    }

    #[test]
    fn a_slime_landing_stays_upward_after_item_friction() {
        // ItemEntity then multiplies Y by 0.98F and applies -0.5 only if still
        // negative on the ground. A slime bounce must remain positive.
        let bounced =
            vertical_collision_velocity(-1.0, -0.5, ITEM_GRAVITY, true, true) * f64::from(0.98_f32);
        assert!(bounced > 0.0);
    }

    #[test]
    fn item_air_drag_widens_get_air_drag() {
        // ItemEntity.tick: getAirDrag 0.98F, not the f64 0.98 (#6814).
        let mut item = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.2, -0.1);
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let facts = BlockFacts {
            states: Default::default(),
            contacts: Default::default(),
            air: horizon_world::registry::BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
        };
        item.tick_settle(
            &world,
            &facts,
            true,
            ItemStep {
                old_velocity: item.velocity,
                vertical_contact: None,
                movement: Some(item.velocity),
                landed: None,
                prior_fall: item.fall_distance,
                fall_move: None,
            },
            None,
            crate::test_resources::server_loop_context(),
        );
        assert_eq!(item.velocity.x.to_bits(), 0x3fb9_1687_3333_3334);
        assert_eq!(item.velocity.y.to_bits(), 0x3fc9_1687_3333_3334);
        assert_eq!(item.velocity.z.to_bits(), 0xbfb9_1687_3333_3334);
    }

    #[test]
    fn item_fluid_drags_widen_float_constants() {
        // setUnderwaterMovement 0.99F / 5.0E-4F; setUnderLavaMovement 0.95F.
        let mut water = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.01, -0.2);
        water.set_fluid_movement(0.99_f32);
        assert_eq!(water.velocity.x.to_bits(), 0x3fb9_5810_6666_6667);
        assert_eq!(water.velocity.y.to_bits(), 0x3f85_8106_25ae_147b);
        assert_eq!(water.velocity.z.to_bits(), 0xbfc9_5810_6666_6667);
        let mut lava = super::honey_slide_tests::falling_item(0.5, 64.0, 0.5, 0.1, 0.01, -0.2);
        lava.set_fluid_movement(0.95_f32);
        assert_eq!(lava.velocity.x.to_bits(), 0x3fb8_51eb_8000_0000);
        assert_eq!(lava.velocity.y.to_bits(), 0x3f85_8106_25ae_147b);
        assert_eq!(lava.velocity.z.to_bits(), 0xbfc8_51eb_8000_0000);
    }

    #[test]
    #[ignore = "daily"]
    fn a_slime_bounce_marks_the_item_for_immediate_sync() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let slime = assets
            .registry
            .default_state("minecraft:slime_block")
            .unwrap();
        for x in 19..=21 {
            for z in 19..=21 {
                world.set(x, 3, z, slime).unwrap();
            }
        }
        // ItemEntity.tick sets needsSync when getDeltaMovement().subtract(oldMovement).lengthSqr() > 0.01.
        let mut falling = grounded_item();
        falling.position = Vec3::new(20.5, 4.2, 20.5);
        falling.previous = falling.position;
        falling.velocity = Vec3::new(0.0, -0.5, 0.0);
        falling.on_ground = false;
        falling.age = 0;
        falling.id = 1;
        falling.tick(
            &world,
            assets.registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            None,
            None,
        );
        assert_eq!(falling.position.y, 4.0);
        assert!(falling.velocity.y > 0.0);
        assert!(falling.on_ground);
        assert!(falling.needs_sync);

        // An idle tick where velocity only steps by -0.04 (0.04^2 = 0.0016 <= 0.01)
        // does not set needs_sync.
        falling.velocity = Vec3::ZERO;
        falling.needs_sync = false;
        falling.tick(
            &world,
            assets.registry,
            facts,
            collision,
            false,
            &fluids,
            &[],
            None,
            None,
        );
        assert!(!falling.needs_sync);
    }
}

#[cfg(test)]
mod unstuck_tests {
    use super::*;

    const BORDER: BorderBounds = BorderBounds {
        min_x: -1.0e6,
        min_z: -1.0e6,
        max_x: 1.0e6,
        max_z: 1.0e6,
    };

    /// A level of full blocks at `solid`; every other cell is air.
    fn shapes(solid: &[(i32, i32, i32)]) -> impl FnMut(BlockPos) -> Option<VoxelShape> + '_ {
        move |p| {
            if solid.contains(&(p.x, p.y, p.z)) {
                VoxelShape::from_box(Aabb::block(p)).ok()
            } else {
                None
            }
        }
    }

    /// `level.noCollision(box)` over the same cells the search reads.
    fn free(solid: &[(i32, i32, i32)], b: Aabb) -> bool {
        !solid
            .iter()
            .any(|&(x, y, z)| Aabb::block(BlockPos::new(x, y, z)).intersects(b))
    }

    #[test]
    fn an_orb_spawned_in_a_block_moves_to_a_free_box() {
        // One block at y 0..1 and an orb standing in its upper half, as a mob
        // killed inside one leaves it: its box overlaps the block by 0.1.
        let solid = [(0, 0, 0)];
        let at = Vec3::new(0.5, 0.9, 0.5);
        let moved = ExperienceOrb::unstuck(at, &BORDER, shapes(&solid)).expect("the orb moves");
        // The nearest free box sits on the block's top face.
        assert_eq!(moved, Vec3::new(0.5, 1.0, 0.5));
        assert!(!ExperienceOrb::box_at(moved).intersects(Aabb::block(BlockPos::new(0, 0, 0))));
    }

    #[test]
    fn an_orb_in_open_air_keeps_its_position() {
        let solid = [(0, 0, 0)];
        let at = Vec3::new(0.5, 2.0, 0.5);
        assert!(free(&solid, ExperienceOrb::box_at(at)));
        // Nothing to move for: the spawn sites keep the position as given.
        assert_eq!(ExperienceOrb::unstuck(at, &BORDER, shapes(&solid)), None);
    }
}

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
                    assets.registry,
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
                    assets.registry,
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
                assets.registry,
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
mod armor_stand_motion_tests {
    use super::*;

    /// `Entity.move` scales any move of a stuck entity by its stuck multiplier and clears it,
    /// a shulker lid's shove too: a stand stuck in a cobweb shoved 0.4 east moves 0.1, and
    /// its next move is free.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_shove_of_a_stand_stuck_in_a_cobweb_is_scaled_and_clears_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts, collision) = (&v.assets, &v.facts, &v.collision);
        let registry = assets.registry;
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        let web = registry.default_state("minecraft:cobweb").unwrap();
        world.set(20, 10, 20, web).unwrap();
        let mut stand = ArmorStand::new(1, Vec3::new(20.5, 10.0, 20.5), 0.0);
        stand.stick_in_blocks(&world, facts);
        assert!(stand.stuck.length_squared() > 0.0, "the web holds it");
        let scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        stand.shove(
            scene,
            Vec3::new(0.4, 0.0, 0.0),
            None,
            &[],
            horizon_world::entity_move::MoverType::Shulker,
            crate::test_resources::server_loop_context(),
        );
        assert!(
            (stand.position.x - 20.6).abs() < 1.0e-9,
            "0.25 of the shove: x {}",
            stand.position.x
        );
        assert_eq!(stand.stuck, Vec3::ZERO, "the shove used the multiplier");
    }

    #[test]
    #[ignore = "daily"]
    fn honey_slide_runs_after_stand_travel_and_preserves_no_physics_controls() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts) = (&v.assets, &v.facts);
        let (collision, motion) = (&v.collision, &v.motion);
        let mut world = World::new(assets.registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        for (z, name) in [(4, "minecraft:honey_block"), (10, "minecraft:stone")] {
            for y in 100..=120 {
                world
                    .set(6, y, z, assets.registry.default_state(name).unwrap())
                    .unwrap();
            }
        }
        // Independently captured Java values after five actual ticks.
        for (z, no_gravity, marker, y, vy, grounded) in [
            (
                4.5,
                false,
                false,
                117.51156798899842,
                -0.12740000247955321,
                false,
            ),
            (10.5, false, false, 118.0, -0.0784000015258789, true),
            (4.5, true, false, 118.0, 0.0, false),
            (4.5, false, true, 118.0, 0.0, false),
        ] {
            let mut stand = ArmorStand::new(1, Vec3::new(5.78, 118.0, z), 0.0);
            // Match the freshly summoned entity rather than the placement constructor.
            stand.on_ground = false;
            stand.no_gravity = no_gravity;
            stand.marker = marker;
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            for _ in 0..5 {
                stand.tick(&mut scene, facts, &motion.climbing, false, None);
            }
            assert_eq!(
                stand.position,
                Vec3::new(5.78, y, z),
                "NoGravity={no_gravity}, Marker={marker}"
            );
            assert_eq!(stand.velocity, Vec3::new(0.0, vy, 0.0));
            assert_eq!(stand.on_ground, grounded);
        }
    }

    #[test]
    fn a_name_tag_names_a_live_stand_and_unnamed_tags_pass() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        let mut tag = ItemStack::new("minecraft:name_tag", 4);
        assert!(!stand.name_with_tag(&tag));
        assert!(stand.custom_name.is_none());
        let name = horizon_core::nbt::Tag::compound([
            ("text", horizon_core::nbt::Tag::String("Bob".into())),
            ("color", horizon_core::nbt::Tag::String("gold".into())),
        ]);
        tag.data_mut().custom_name = Some(name.clone());
        assert!(stand.name_with_tag(&tag));
        assert_eq!(stand.custom_name, Some(crate::component::name_text(&name)));
        assert_eq!(stand.health, 20.0);
        assert!(!stand.name_with_tag(&ItemStack::new("minecraft:name_tag", 3)));
        stand.health = 0.0;
        tag.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Other".into()));
        assert!(
            stand.name_with_tag(&tag),
            "a dead target still handles the named tag"
        );
        assert_eq!(stand.custom_name, Some(crate::component::name_text(&name)));
    }

    #[test]
    fn a_new_stand_starts_with_matching_previous() {
        let at = Vec3::new(1.0, 2.0, 3.0);
        let stand = ArmorStand::new(1, at, 90.0);
        assert_eq!(stand.previous, at);
        assert_eq!(stand.position, at);
    }

    fn tick_stand(
        stand: &mut ArmorStand,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry<'_>,
    ) {
        let mut scene = SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        let empty = Default::default();
        let climbing = horizon_world::climbing::ClimbingRegistry::new(
            collision.registry(),
            &empty,
            &empty,
            &empty,
        )
        .unwrap();
        stand.tick(&mut scene, facts, &climbing, false, None);
    }

    #[test]
    #[ignore = "daily"]
    fn climbing_uses_actual_blocks_and_post_collision_position() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts) = (&v.assets, &v.facts);
        let (collision, motion) = (&v.collision, &v.motion);
        let registry = assets.registry;
        let state = |name, properties: &[(&str, &str)]| {
            let mut state = registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone();
            for (key, value) in properties {
                state.properties.insert((*key).into(), (*value).into());
            }
            registry.id(&state).unwrap()
        };
        let new_world = || {
            let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
            world.chunks.insert(
                (1, 1),
                std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
            );
            world
        };
        for (name, properties, ladder_below, climbable) in [
            ("minecraft:air", vec![], false, false),
            ("minecraft:ladder", vec![("facing", "west")], false, true),
            ("minecraft:vine", vec![("east", "true")], false, true),
            ("minecraft:twisting_vines_plant", vec![], false, true),
            ("minecraft:weeping_vines_plant", vec![], false, true),
            (
                "minecraft:oak_trapdoor",
                vec![("open", "true"), ("facing", "west")],
                true,
                true,
            ),
            (
                "minecraft:oak_trapdoor",
                vec![("open", "true"), ("facing", "east")],
                true,
                false,
            ),
        ] {
            let mut world = new_world();
            world.set(20, 10, 20, state(name, &properties)).unwrap();
            if ladder_below {
                world
                    .set(20, 9, 20, state("minecraft:ladder", &[("facing", "west")]))
                    .unwrap();
            }
            let mut stand = ArmorStand::new(1, Vec3::new(20.5, 10.0, 20.5), 0.0);
            stand.velocity.y = -0.5;
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            stand.tick(&mut scene, facts, &motion.climbing, false, None);
            let fall = if climbable { f64::from(0.15f32) } else { 0.5 };
            assert!(
                (stand.position.y - (10.0 - fall)).abs() < 1e-9,
                "{name} {properties:?}"
            );
        }
        // A wall collision inside a ladder lifts before gravity and drag.
        let mut world = new_world();
        world
            .set(20, 10, 20, state("minecraft:ladder", &[("facing", "west")]))
            .unwrap();
        for y in 10..13 {
            world.set(21, y, 20, state("minecraft:stone", &[])).unwrap();
        }
        let mut stand = ArmorStand::new(1, Vec3::new(20.74, 10.0, 20.5), 0.0);
        stand.velocity = Vec3::new(1.0, 0.0, 0.0);
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        stand.tick(&mut scene, facts, &motion.climbing, false, None);
        assert!((stand.velocity.y - (0.2 - 0.08) * f64::from(0.98f32)).abs() < 1e-9);
    }

    /// `Entity.collectColliders` (#7080): the world border's wall stops an
    /// armor stand as it stops the player. A border of size 10 around
    /// (20, 20) has its east wall at x = 25; the stand starts at x = 24 on the
    /// test scene's flat ground, moving 1.5 east.
    #[test]
    #[ignore = "daily"]
    fn the_world_border_stops_an_armor_stand() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let collision = &v.collision;
        let world = World::test_scene(assets, render, 3).unwrap();
        let border = BorderGeometry::new([20.0, 20.0], 10.0, 29_999_984).unwrap();
        for bordered in [false, true] {
            let mut stand = ArmorStand::new(1, Vec3::new(24.0, 4.0, 20.5), 0.0);
            stand.on_ground = true;
            stand.velocity = Vec3::new(1.5, 0.0, 0.0);
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            let empty = Default::default();
            let climbing = horizon_world::climbing::ClimbingRegistry::new(
                collision.registry(),
                &empty,
                &empty,
                &empty,
            )
            .unwrap();
            stand.tick(
                &mut scene,
                facts,
                &climbing,
                false,
                bordered.then_some(&border),
            );
            let east = stand.bounds().max_position().x;
            if bordered {
                assert!(
                    (east - 25.0).abs() < 1.0e-7,
                    "stops on the wall, got {east}"
                );
            } else {
                assert!(east > 25.0, "no border: goes on, got {east}");
            }
        }
    }

    /// `Entity.collide` (#11877): the boxes `getEntityCollisions` gives a
    /// stand (a shulker's here, one block on the test scene's ground, whose
    /// top is at y = 4) stop it as blocks do. Dropped from y = 8 it rests on
    /// the box's top at y = 5; sliding east at 2 blocks a tick from x = 18 it
    /// stops with its east side on the box's west face, x = 20. With no boxes
    /// it falls to the ground and slides on.
    #[test]
    #[ignore = "daily"]
    fn a_stand_lands_on_and_stops_at_the_entity_boxes_it_is_given() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let collision = &v.collision;
        let world = World::test_scene(assets, render, 3).unwrap();
        let empty = Default::default();
        let climbing = horizon_world::climbing::ClimbingRegistry::new(
            collision.registry(),
            &empty,
            &empty,
            &empty,
        )
        .unwrap();
        let shulker = Aabb::new(Vec3::new(20.0, 4.0, 20.0), Vec3::new(21.0, 5.0, 21.0));
        let context = crate::test_resources::server_loop_context();
        let run = |stand: &mut ArmorStand, boxes: &[Aabb], ticks: usize| {
            for _ in 0..ticks {
                let mut scene = SceneCollisions {
                    world: &world,
                    binding: collision,
                    subject: None,
                };
                if let Some(step) = stand.tick_move(
                    &mut scene,
                    facts,
                    &climbing,
                    StandMedium::Air,
                    None,
                    boxes,
                    context,
                ) {
                    stand.tick_settle(StandMedium::Air, step);
                }
            }
        };
        for (boxes, floor) in [(&[shulker][..], 5.0), (&[][..], 4.0)] {
            let mut stand = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
            run(&mut stand, boxes, 20);
            let y = stand.position.y;
            assert!((y - floor).abs() < 1.0e-9, "rests at {floor}, got {y}");
            assert!(stand.on_ground, "on the ground at {floor}");
        }
        for (boxes, blocked) in [(&[shulker][..], true), (&[][..], false)] {
            let mut stand = ArmorStand::new(1, Vec3::new(18.0, 4.0, 20.5), 0.0);
            stand.on_ground = true;
            stand.velocity = Vec3::new(2.0, 0.0, 0.0);
            run(&mut stand, boxes, 1);
            let east = stand.bounds().max_position().x;
            if blocked {
                assert!((east - 20.0).abs() < 1.0e-7, "stops at the box, got {east}");
                assert_eq!(stand.velocity.x, 0.0, "the wall takes its speed");
            } else {
                assert!((east - 20.25).abs() < 1.0e-7, "goes on, got {east}");
            }
        }
    }

    /// `LivingEntity.travelFallFlying`: a stand whose FallFlying flag is
    /// set (from its save) glides — from rest at pitch 0 the glide's first
    /// step is gravity × (−1 + 0.75) lifted by 10%, dragged 0.98:
    /// 0.08 × −0.25 × 0.9 × 0.98 = −0.01764 — instead of the air path's
    /// −0.0784 with no move. On a climbable it travels as in air and the
    /// flag clears; in lava the fluid branch takes the tick and it does
    /// not glide at all.
    #[test]
    #[ignore = "daily"]
    fn a_fall_flying_flag_glides_a_stand_until_a_climbable_stops_it() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let collision = &v.collision;
        let world = World::test_scene(assets, render, 3).unwrap();
        let climbing = &v.motion.climbing;
        let context = crate::test_resources::server_loop_context();
        let tick = |stand: &mut ArmorStand| {
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            if let Some(step) = stand.tick_move(
                &mut scene,
                facts,
                climbing,
                StandMedium::Air,
                None,
                &[],
                context,
            ) {
                stand.tick_settle(StandMedium::Air, step);
            }
        };
        let mut gliding = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
        gliding.fall_flying = true;
        // The collider query expands by this planned delta, glide included.
        assert!(
            (gliding
                .planned_move_velocity(&world, climbing, StandMedium::Air)
                .y
                + 0.01764)
                .abs()
                < 1.0e-6,
            "planned glide delta"
        );
        tick(&mut gliding);
        assert!(
            (gliding.velocity.y + 0.01764).abs() < 1.0e-6,
            "one glide step, got {}",
            gliding.velocity.y
        );
        assert!(
            (gliding.position.y - (8.0 - 0.01764)).abs() < 1.0e-6,
            "the glide moves it, got {}",
            gliding.position.y
        );
        let mut plain = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
        tick(&mut plain);
        assert!(
            (plain.velocity.y + 0.0784).abs() < 1.0e-6,
            "air gravity after a still move, got {}",
            plain.velocity.y
        );
        assert_eq!(plain.position.y, 8.0);
        // In lava the fluid branch takes the tick (`LivingEntity.travel`
        // dispatches fluid before fall-flying): no glide move, and the
        // lava settle sinks a resting stand by gravity / 4.
        let mut lava_stand = ArmorStand::new(1, Vec3::new(20.5, 8.0, 20.5), 0.0);
        lava_stand.fall_flying = true;
        {
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            if let Some(step) = lava_stand.tick_move(
                &mut scene,
                facts,
                climbing,
                StandMedium::Lava { shallow: false },
                None,
                &[],
                context,
            ) {
                lava_stand.tick_settle(StandMedium::Lava { shallow: false }, step);
            }
        }
        assert_eq!(lava_stand.position.y, 8.0, "lava does not glide");
        assert!(
            (lava_stand.velocity.y + 0.02).abs() < 1.0e-9,
            "deep lava sink from rest, got {}",
            lava_stand.velocity.y
        );
        assert!(lava_stand.fall_flying, "fluid travel leaves the flag");
        // On a ladder the glide stops: the air path's climb clamp moves
        // it −0.15, and the flag clears.
        let mut ladder_state = assets
            .registry
            .state(assets.registry.default_state("minecraft:ladder").unwrap())
            .unwrap()
            .clone();
        ladder_state
            .properties
            .insert("facing".into(), "west".into());
        let ladder = assets.registry.id(&ladder_state).unwrap();
        let mut world = world;
        world.set(20, 6, 20, ladder).unwrap();
        let tick = |stand: &mut ArmorStand| {
            let mut scene = SceneCollisions {
                world: &world,
                binding: collision,
                subject: None,
            };
            if let Some(step) = stand.tick_move(
                &mut scene,
                facts,
                climbing,
                StandMedium::Air,
                None,
                &[],
                context,
            ) {
                stand.tick_settle(StandMedium::Air, step);
            }
        };
        let mut climbing_stand = ArmorStand::new(1, Vec3::new(20.5, 6.0, 20.5), 0.0);
        climbing_stand.fall_flying = true;
        climbing_stand.velocity = Vec3::new(0.0, -1.0, 0.0);
        tick(&mut climbing_stand);
        assert!(!climbing_stand.fall_flying, "the climbable stops the glide");
        assert!(
            (climbing_stand.position.y - 5.85).abs() < 1.0e-6,
            "clamped to the climb slide, got {}",
            climbing_stand.position.y
        );
    }

    #[test]
    fn a_stand_in_lava_halves_its_motion_and_sinks_by_a_quarter_of_gravity() {
        // LivingEntity.travelInLava, measured on the real server: a stand at
        // rest in deep lava has Motion.y -0.02, then -0.03, then -0.035.
        let step = StandStep {
            falling: true,
            friction: 1.0,
            gliding: false,
        };
        let mut stand = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
        let mut seen = Vec::new();
        for _ in 0..3 {
            stand.tick_settle(StandMedium::Lava { shallow: false }, step);
            seen.push(stand.velocity.y);
        }
        for (got, want) in seen.iter().zip([-0.02, -0.03, -0.035]) {
            assert!((got - want).abs() < 1e-12, "got {got}, want {want}");
        }
        // Shallow lava also applies the 0.8 and the gravity / 16 sink.
        let mut shallow = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
        shallow.velocity = Vec3::new(0.2, -0.1, 0.0);
        shallow.tick_settle(StandMedium::Lava { shallow: true }, step);
        assert!((shallow.velocity.x - 0.1).abs() < 1e-12);
        let want = -0.1 * f64::from(0.8f32) - 0.08 / 16.0 - 0.08 / 4.0;
        assert!((shallow.velocity.y - want).abs() < 1e-12);
        // Air is unchanged: gravity, then the 0.98 drag.
        let mut air = ArmorStand::new(1, Vec3::new(0.5, 100.0, 0.5), 0.0);
        air.tick_settle(StandMedium::Air, step);
        assert!((air.velocity.y + 0.0784).abs() < 1e-6);
    }

    #[test]
    fn lava_depth_picks_the_shallow_or_deep_travel() {
        assert_eq!(StandMedium::from_heights(0.0, 0.0), StandMedium::Air);
        assert_eq!(StandMedium::from_heights(0.3, 1.0), StandMedium::Water);
        assert_eq!(
            StandMedium::from_heights(0.0, 0.4),
            StandMedium::Lava { shallow: true }
        );
        assert_eq!(
            StandMedium::from_heights(0.0, 1.975),
            StandMedium::Lava { shallow: false }
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_tick_keeps_the_previous_position_for_interpolation() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
        let world = World::test_scene(assets, render, 3).unwrap();
        let start = Vec3::new(20.5, 20.0, 20.5);
        let mut stand = ArmorStand::new(1, start, 0.0);
        stand.on_ground = false;
        // A summoned stand has no motion yet: the first tick only builds it
        // (vanilla moves by the velocity, then applies gravity), so it falls
        // from the second tick on (measured on the real server: drop 0, 0, 0.0784 blocks).
        tick_stand(&mut stand, &world, facts, collision);
        assert_eq!(stand.position, start);
        assert!((stand.velocity.y + 0.0784).abs() < 1e-6);
        tick_stand(&mut stand, &world, facts, collision);
        assert_eq!(stand.previous, start);
        assert!(
            stand.position.y < start.y,
            "an airborne stand must fall, y={}",
            stand.position.y
        );
        let mid = stand.previous.y + (stand.position.y - stand.previous.y) * 0.5;
        assert!(
            mid < start.y && mid > stand.position.y,
            "alpha 0.5 must sit between previous and current"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_no_gravity_stand_stays_put() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
        let world = World::test_scene(assets, render, 3).unwrap();
        let start = Vec3::new(20.5, 20.0, 20.5);
        let mut stand = ArmorStand::new(1, start, 0.0);
        stand.on_ground = false;
        stand.no_gravity = true;
        // ArmorStand.travel does nothing without physics: measured on the real
        // server, Pos and Motion stay exactly as summoned for every tick.
        for _ in 0..5 {
            tick_stand(&mut stand, &world, facts, collision);
            assert_eq!(stand.position, start);
            assert_eq!(stand.velocity, Vec3::ZERO);
        }
        stand.no_gravity = false;
        tick_stand(&mut stand, &world, facts, collision);
        tick_stand(&mut stand, &world, facts, collision);
        assert!(stand.position.y < start.y, "gravity again once cleared");
    }

    #[test]
    #[ignore = "daily"]
    fn leather_boots_walk_on_powder_snow() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        for x in 19..=21 {
            for z in 19..=21 {
                world.set(x, 10, z, snow).unwrap();
            }
        }
        let start = Vec3::new(20.5, 11.0, 20.5);
        let mut bare = ArmorStand::new(1, start, 0.0);
        bare.on_ground = true;
        for _ in 0..8 {
            tick_stand(&mut bare, &world, facts, collision);
        }
        assert!(
            bare.position.y < start.y - 0.2,
            "bare feet must sink into powder snow, y={}",
            bare.position.y
        );

        let mut booted = ArmorStand::new(2, start, 0.0);
        booted.on_ground = true;
        booted.equipment[2] = Some(ItemStack::new("minecraft:leather_boots", 1));
        for _ in 0..8 {
            tick_stand(&mut booted, &world, facts, collision);
        }
        assert!(
            (booted.position.y - start.y).abs() < 1.0e-6,
            "leather boots must walk on powder snow, y={}",
            booted.position.y
        );

        // `PowderSnowBlock.canEntityWalkOnPowderSnow` asks the entity type tag
        // first: a stand a datapack put in `powder_snow_walkable_mobs` walks
        // on it barefoot.
        let mut tagged = ArmorStand::new(3, start, 0.0);
        tagged.on_ground = true;
        tagged.powder_snow_walkable = true;
        for _ in 0..8 {
            tick_stand(&mut tagged, &world, facts, collision);
        }
        assert!(
            (tagged.position.y - start.y).abs() < 1.0e-6,
            "a stand in the powder snow walkable tag must walk on powder snow, y={}",
            tagged.position.y
        );
    }

    /// `PowderSnowBlock.getCollisionShape`: a stand that has fallen over 2.5 blocks lands on
    /// the 0.9 high falling shape (vanilla 26.3: a stand dropped 6 blocks stops at y 301.9 on
    /// powder snow at 301); with a shorter fall it goes into the snow.
    #[test]
    #[ignore = "daily"]
    fn a_stand_falling_far_lands_on_top_of_powder_snow() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, render, collision, facts) = (&v.assets, &v.render, &v.collision, &v.facts);
        let mut world = World::test_scene(assets, render, 3).unwrap();
        let snow = assets
            .registry
            .default_state("minecraft:powder_snow")
            .unwrap();
        world.set(20, 10, 20, snow).unwrap();
        let top = 10.0 + f64::from(0.9f32);
        let drop = |fall_distance: f64| {
            let mut stand = ArmorStand::new(1, Vec3::new(20.5, 11.2, 20.5), 0.0);
            stand.velocity = Vec3::new(0.0, -0.5, 0.0);
            stand.enchantment_fall_distance = fall_distance;
            tick_stand(&mut stand, &world, facts, collision);
            stand.position.y
        };
        let landed = drop(3.0);
        assert!(
            (landed - top).abs() < 1.0e-9,
            "a fall over 2.5 blocks lands on the falling shape, y={landed}"
        );
        assert!(drop(1.0) < top, "a short fall goes into the snow");
    }

    /// `LivingEntity.handleOnClimbable` forgets the fall before the move, so powder snow sees
    /// the forgotten fall: a stand that fell 3 blocks onto a ladder over powder snow climbs down
    /// into the snow (0.15 a tick) instead of landing on its 0.9 high falling shape.
    #[test]
    #[ignore = "daily"]
    fn a_stand_on_a_ladder_over_powder_snow_goes_into_it_after_the_climb_reset() {
        let Some(v) = crate::test_fixtures::vanilla() else {
            return;
        };
        let (assets, facts) = (&v.assets, &v.facts);
        let (collision, motion) = (&v.collision, &v.motion);
        let registry = assets.registry;
        let mut ladder = registry
            .state(registry.default_state("minecraft:ladder").unwrap())
            .unwrap()
            .clone();
        ladder.properties.insert("facing".into(), "west".into());
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (1, 1),
            std::sync::Arc::new(crate::chunk::Chunk::empty(1, 1)),
        );
        world
            .set(20, 11, 20, registry.id(&ladder).unwrap())
            .unwrap();
        let snow = registry.default_state("minecraft:powder_snow").unwrap();
        world.set(20, 10, 20, snow).unwrap();
        let mut stand = ArmorStand::new(1, Vec3::new(20.5, 11.0, 20.5), 0.0);
        stand.velocity.y = -0.5;
        stand.enchantment_fall_distance = 3.0;
        let mut scene = SceneCollisions {
            world: &world,
            binding: collision,
            subject: None,
        };
        stand.tick(&mut scene, facts, &motion.climbing, false, None);
        let climbed = 11.0 - f64::from(0.15f32);
        assert!(
            (stand.position.y - climbed).abs() < 1.0e-9,
            "the climb forgot the fall: into the snow, y={}",
            stand.position.y
        );
    }

    /// A stand without leather boots collides in the context it always had for content
    /// shapes declared per entity class (none, as a position context), with the entity
    /// powder snow asks about; with boots it is the living context it had.
    #[test]
    fn a_stand_keeps_its_collision_context_class() {
        use horizon_world::collision_context::EntityContextKind;
        let mut stand = ArmorStand::new(1, Vec3::new(0.5, 64.0, 0.5), 0.0);
        stand.enchantment_fall_distance = 3.0;
        let bare = SceneCollisions::subject_context(Some(stand.powder_snow_subject()), 64.0);
        assert_eq!(bare.entity_kind(), EntityContextKind::None);
        assert!(bare.entity().is_some(), "powder snow sees the stand");
        stand.equipment[2] = Some(ItemStack::new("minecraft:leather_boots", 1));
        let booted = SceneCollisions::subject_context(Some(stand.powder_snow_subject()), 64.0);
        assert_eq!(booted.entity_kind(), EntityContextKind::Living);
    }
}

#[cfg(test)]
mod item_destroyed_tests {
    use super::*;

    fn item(id: &str, contents: &[(&str, u32)]) -> ItemEntity {
        let mut stack = ItemStack::new(id, 1);
        stack.data_mut().bundle_contents = contents
            .iter()
            .map(|(id, count)| ItemStack::new(id, *count))
            .collect();
        dropped_item(Vec3::new(8.5, 64.0, 8.5), stack)
    }

    /// `BundleItem.onDestroyed` (`ItemStack.onDestroyed` → `dropContents`):
    /// the damage that empties an item's health (`ItemEntity.hurtServer`,
    /// which `environment_tick` calls for fire, lava and cactus) hands back
    /// the bundle's stacks, and the bundle keeps none of them.
    #[test]
    fn a_destroyed_bundle_spills_its_contents() {
        let mut bundle = item(
            "minecraft:bundle",
            &[("minecraft:stone", 3), ("minecraft:diamond", 1)],
        );
        // Above zero after the hit: nothing leaves the bundle.
        assert_eq!(bundle.hurt(1), None);
        assert_eq!(bundle.health, 4);
        let spent = bundle.hurt(4).expect("the hit that destroys it");
        assert_eq!(
            spent
                .iter()
                .map(|s| (&*s.item, s.count))
                .collect::<Vec<_>>(),
            [("minecraft:stone", 3), ("minecraft:diamond", 1)]
        );
        assert!(
            bundle
                .stack
                .data()
                .is_none_or(|d| d.bundle_contents.is_empty()),
            "the destroyed bundle keeps nothing inside"
        );
        // A second hit has nothing left to spill, and an item that holds
        // nothing never reports any.
        assert_eq!(bundle.hurt(1), Some(Vec::new()));
        assert_eq!(item("minecraft:stone", &[]).hurt(5), Some(Vec::new()));
    }

    /// `BlockItem.onDestroyed`: the same death path spills a container item's
    /// `container` — a shulker box's stacks — in slot order, and the box keeps
    /// no slot filled.
    #[test]
    fn a_destroyed_shulker_box_spills_its_container() {
        let mut box_item = item("minecraft:shulker_box", &[]);
        box_item.stack.data_mut().container = vec![
            (20, ItemStack::new("minecraft:diamond", 4)),
            (0, ItemStack::new("minecraft:oak_log", 8)),
            (3, ItemStack::new("minecraft:cobblestone", 64)),
        ];
        let spent = box_item.hurt(5).expect("the hit that destroys it");
        assert_eq!(
            spent
                .iter()
                .map(|s| (&*s.item, s.count))
                .collect::<Vec<_>>(),
            [
                ("minecraft:oak_log", 8),
                ("minecraft:cobblestone", 64),
                ("minecraft:diamond", 4),
            ]
        );
        assert!(
            box_item.stack.data().is_none_or(|d| d.container.is_empty()),
            "the destroyed box keeps no slot filled"
        );
    }
}

#[cfg(test)]
mod experience_cost_tests {
    use super::Experience;

    /// Java's `int` arithmetic wraps; a huge or very negative level must not
    /// panic where overflow checks are on.
    #[test]
    fn needed_wraps_for_levels_out_of_range() {
        assert_eq!(Experience::needed(0), 7);
        assert_eq!(Experience::needed(15), 37);
        assert_eq!(Experience::needed(30), 112);
        assert_eq!(
            Experience::needed(i32::MAX),
            (i32::MAX - 30).wrapping_mul(9).wrapping_add(112)
        );
        assert_eq!(
            Experience::needed(i32::MIN),
            i32::MIN.wrapping_mul(2).wrapping_add(7)
        );
    }
}
#[cfg(test)]
mod stand_effect_tests {
    use super::*;

    /// `MobEffectInstance.tickServer` on a stand: a finite effect counts
    /// down and promotes its hidden weaker instance when it spends;
    /// an infinite one never counts down.
    #[test]
    fn a_stands_effects_count_down_and_promote_their_hidden_instance() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        assert!(stand.add_effect_with("minecraft:speed", 2, 1, false, true));
        assert!(stand.add_effect_with("minecraft:speed", 200, 0, true, false));
        assert!(stand.add_effect_with("minecraft:unluck", -1, 0, false, true));
        assert_eq!(stand.effect_chains.len(), 1);
        stand.tick_effects(20.0);
        assert_eq!(
            stand
                .effects
                .iter()
                .find(|e| e.id == "minecraft:speed")
                .map(|e| e.duration),
            Some(1)
        );
        stand.tick_effects(20.0);
        // The spent strong instance is replaced by its hidden weaker one,
        // which itself counted down with it (200 -> 198).
        let speed = stand
            .effects
            .iter()
            .find(|e| e.id == "minecraft:speed")
            .expect("promoted hidden speed");
        assert_eq!((speed.amplifier, speed.duration), (0, 198));
        assert_eq!(stand.effect_chains.len(), 0);
        assert!(stand.ambient_effects.contains(&"minecraft:speed"));
        assert!(stand.hidden_effects.contains(&"minecraft:speed"));
        assert_eq!(
            stand
                .effects
                .iter()
                .find(|e| e.id == "minecraft:unluck")
                .map(|e| e.duration),
            Some(-1),
            "an infinite effect never counts down"
        );
    }

    /// `RegenerationMobEffect` on a stand: heals 1 when the entering
    /// duration is a multiple of `50 >> amplifier`, clamped to the max
    /// health; an infinite regeneration heals on the stand's tick count.
    #[test]
    fn regeneration_heals_a_stand_on_its_interval_and_clamps() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.health = 10.0;
        stand.add_effect_with("minecraft:regeneration", 51, 0, false, true);
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 10.0, "51 is no multiple of 50");
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 11.0, "healed at duration 50");
        stand.health = 19.5;
        stand.effects[0].duration = 100;
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 20.0, "the heal stops at the max health");
        // Amplifier 1 halves the interval to 25 ticks.
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.health = 10.0;
        stand.add_effect_with("minecraft:regeneration", 25, 1, false, true);
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 11.0);

        // An infinite effect times by the stand's tick count (`age`), which
        // the game tick advances whether or not an effect is active: at
        // tick count 49 there is no heal, at 50 there is.
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.health = 10.0;
        stand.age = 49;
        stand.add_effect_with("minecraft:regeneration", -1, 0, false, true);
        assert!(!stand.effects_will_tick());
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 10.0, "no heal at tick count 49");
        stand.age = 50;
        assert!(stand.effects_will_tick());
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 11.0, "healed at tick count 50");
    }

    /// `HealOrHarmMobEffect` on a stand: instant health heals `4 << amplifier`
    /// on every tick the effect has time left; instant damage's magic hurt is
    /// refused by `ArmorStand.hurtServer`, as poison's and wither's are.
    #[test]
    fn instant_health_heals_a_stand_but_the_harmful_periodics_do_not_hurt_it() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.health = 10.0;
        stand.add_effect_with("minecraft:instant_health", 3, 0, false, true);
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 14.0);
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 18.0);
        stand.tick_effects(20.0);
        assert_eq!(stand.health, 20.0, "clamped at the max health");
        assert!(stand.effects.is_empty(), "spent after its 3 ticks");

        for (effect, duration) in [
            ("minecraft:poison", 25),
            ("minecraft:wither", 40),
            ("minecraft:instant_damage", 5),
        ] {
            let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
            stand.health = 10.0;
            stand.add_effect_with(effect, duration, 0, false, true);
            stand.tick_effects(20.0);
            assert_eq!(
                stand.health, 10.0,
                "{effect} at its hurting tick leaves the stand's health alone"
            );
        }
    }

    /// `AbsorptionMobEffect` on a stand: with no absorption amount left its
    /// tickServer drops the effect before it counts down; with some left it
    /// counts down like any other effect.
    #[test]
    fn an_absorption_effect_without_absorption_left_drops() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.add_effect_with("minecraft:absorption", 10, 0, false, true);
        stand.tick_effects(20.0);
        assert!(stand.effects.is_empty(), "dropped on its first tick");

        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.absorption_amount = 4.0;
        stand.add_effect_with("minecraft:absorption", 10, 0, false, true);
        stand.tick_effects(20.0);
        assert_eq!(
            stand
                .effects
                .iter()
                .find(|e| e.id == "minecraft:absorption")
                .map(|e| e.duration),
            Some(9)
        );
    }

    /// `hasRemainingDuration` on a stand: a loaded non-positive finite
    /// duration (here `i32::MIN`) ticks nothing — no decrement (which would
    /// wrap to MAX), no hidden-chain countdown — and the retain drops the
    /// effect with its chain, as vanilla's tickServer returning false does.
    #[test]
    fn a_spent_duration_ticks_out_instead_of_wrapping() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        stand.effects.push(crate::mobs::StoredEffect::new(
            "minecraft:speed",
            i32::MIN,
            0,
        ));
        stand
            .effect_chains
            .push(crate::effects::EffectInstance::new(
                "minecraft:speed",
                100,
                0,
            ));
        stand.tick_effects(20.0);
        assert!(
            stand.effects.is_empty() && stand.effect_chains.is_empty(),
            "the spent effect and its hidden chain drop together"
        );
    }

    /// The stand tick's counters gate: an infinite effect with no hidden
    /// chain ticking behind it changes nothing, so the stand stays
    /// untouched; a finite hidden chain behind an infinite effect, a
    /// finite effect and a spent effect (which `tick_effects` drops) all
    /// still wake it.
    #[test]
    fn effects_will_tick_only_when_tick_effects_would_change_something() {
        let mut stand = ArmorStand::new(1, Vec3::ZERO, 0.0);
        assert!(stand.add_effect_with("minecraft:glowing", -1, 0, false, true));
        assert!(!stand.effects_will_tick());
        stand
            .effect_chains
            .push(crate::effects::EffectInstance::new(
                "minecraft:glowing",
                100,
                0,
            ));
        assert!(stand.effects_will_tick());
        stand.effect_chains[0].duration = 0;
        assert!(!stand.effects_will_tick());

        let mut finite = ArmorStand::new(2, Vec3::ZERO, 0.0);
        assert!(finite.add_effect_with("minecraft:speed", 100, 0, false, true));
        assert!(finite.effects_will_tick());

        let mut spent = ArmorStand::new(3, Vec3::ZERO, 0.0);
        assert!(spent.add_effect_with("minecraft:speed", 0, 0, false, true));
        assert!(spent.effects_will_tick());

        let mut absorption = ArmorStand::new(4, Vec3::ZERO, 0.0);
        assert!(absorption.add_effect_with("minecraft:absorption", -1, 0, false, true));
        assert!(
            absorption.effects_will_tick(),
            "depleted absorption must drop"
        );
        absorption.absorption_amount = 4.0;
        assert!(!absorption.effects_will_tick());
    }
}
#[cfg(test)]
mod orb_underwater_tests;

#[cfg(test)]
mod render_light_tests {
    use super::*;

    fn orb(y: f64) -> ExperienceOrb {
        ExperienceOrb {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: 1,
            position: Vec3::new(0.5, y, 0.5),
            previous: Vec3::new(0.5, y, 0.5),
            velocity: Vec3::new(0.0, 0.0, 0.0),
            value: 3,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            following: None,
            first_tick: false,
            fire_ticks: 0,
            size_answer: None,
        }
    }

    /// `ExperienceOrbRenderer.getBlockLightLevel`: the level's block light
    /// plus 7, clamped to 15; the sky light is the level's own. The orb used
    /// to be drawn at 10 in both nibbles, so an orb in a dark cave was washed
    /// out and one in daylight at block light 5 was too dim.
    #[test]
    fn an_orb_is_seven_brighter_than_the_block_it_sits_in() {
        let light = |sky: i32, block: i32| (sky << 4) | block;
        // Sky 15, block 0 (daylight): sky stays 15, block goes to 7.
        assert_eq!(
            orb(64.0).render_light(light(15, 0)),
            (15 * 16) | ((7 * 16) << 8)
        );
        // A dark cave: sky 0, block 0 -> block 7, and no invented sky light.
        assert_eq!(orb(20.0).render_light(light(0, 0)), (7 * 16) << 8);
        // Torchlight 9 -> 15, the clamp, not 16.
        assert_eq!(orb(20.0).render_light(light(0, 9)), (15 * 16) << 8);
        assert_eq!(
            orb(20.0).render_light(light(15, 15)),
            (15 * 16) | ((15 * 16) << 8)
        );
    }

    /// `Entity.getLightProbePosition` is the eye position: an orb's box is
    /// half a block, so it reads the light of the cell 0.425 above its feet.
    #[test]
    fn an_orb_is_lit_from_the_block_its_eye_is_in() {
        assert_eq!(orb(64.6).light_probe_y().floor(), 65.0);
        assert_eq!(orb(64.6).position.y.floor(), 64.0);
        // EntityDimensions stores the eye height as a float, widened by getEyeY.
        assert_eq!(orb(64.0).light_probe_y(), 64.0 + f64::from(0.425_f32));
    }

    /// `ExperienceOrbRenderer.submit`'s quad: a block tall about the orb's
    /// centre, scaled by 0.3, so it spans -0.075 to +0.225 above the 0.1 the
    /// pose is translated by. Horizon drew a symmetric 0.3 square, a quarter
    /// of the sprite too low.
    #[test]
    fn the_orb_sprite_hangs_a_quarter_below_its_centre() {
        let off = ORB_QUAD.map(|[x, y]| [x * ORB_QUAD_SCALE, 0.1 + y * ORB_QUAD_SCALE]);
        let want = [
            [-0.15, 0.1 - 0.075],
            [0.15, 0.1 - 0.075],
            [0.15, 0.1 + 0.225],
            [-0.15, 0.1 + 0.225],
        ];
        for (got, want) in off.into_iter().zip(want) {
            assert!((got[0] - want[0]).abs() < 1e-6, "{got:?} vs {want:?}");
            assert!((got[1] - want[1]).abs() < 1e-6, "{got:?} vs {want:?}");
        }
    }
}

#[cfg(test)]
mod dropped_item_light_tests {
    use super::*;

    fn item(previous_y: f64, y: f64) -> ItemEntity {
        ItemEntity {
            previous: Vec3::new(0.5, previous_y, 0.5),
            ..dropped_item(Vec3::new(0.5, y, 0.5), ItemStack::new("minecraft:stone", 1))
        }
    }

    /// `Entity.getLightProbePosition` is the eye position, and `EntityType.ITEM`
    /// declares `eyeHeight(0.2125)`. The item used to be lit from the cell of
    /// `base + 0.1`, so a falling item at y = 64.85 read the cell at 64 (block
    /// light of the floor) while its eye at 65.0625 is in the cell at 65.
    #[test]
    fn a_dropped_item_is_lit_from_the_block_its_eye_is_in() {
        let falling = item(64.85, 64.85);
        let probe = falling.light_probe(1.0);
        assert_eq!(probe[1], 64.85 + f64::from(0.2125f32));
        assert_eq!(probe[1].floor(), 65.0);
        // The old probe, `(y + 0.1).floor()`, and the base cell itself.
        assert_eq!((64.85_f64 + 0.1).floor(), 64.0);
        assert_eq!(64.85_f64.floor(), 64.0);
        // Resting on a block top the two agree: the eye is 0.2125 up.
        let resting = item(64.0, 64.0);
        assert_eq!(resting.light_probe(1.0)[1].floor(), 64.0);
        assert_eq!(resting.light_probe(1.0)[1], 64.0 + f64::from(0.2125f32));
    }

    /// Vanilla's item eye height is the `float` `0.2125F` in
    /// `EntityDimensions`, widened to `double` by `getEyeY`; the widened
    /// value differs bit-for-bit from the `f64` literal `0.2125`.
    #[test]
    fn a_dropped_item_eye_height_is_the_widened_float() {
        let widened = f64::from(0.2125f32);
        assert_eq!(widened.to_bits(), f64::from(0.25f32 * 0.85f32).to_bits());
        assert_ne!(widened.to_bits(), 0.2125f64.to_bits());
        assert_eq!(ItemEntity::EYE_HEIGHT.to_bits(), widened.to_bits());
        let resting = item(64.0, 64.0);
        assert_eq!(
            resting.light_probe(1.0)[1].to_bits(),
            (64.0 + widened).to_bits()
        );
        assert_eq!(resting.fluid_eye_y().to_bits(), (64.0 + widened).to_bits());
    }

    /// `Entity.getLightProbePosition(partialTick)` follows `getPosition(partialTick)`:
    /// an item falling a block in one tick is probed halfway between the two
    /// positions in the middle of the frame. The old code read the tick's own
    /// position, so the light jumped a frame early.
    #[test]
    fn an_item_probe_follows_the_frame() {
        let falling = item(64.0, 65.0);
        let mid = falling.light_probe(0.5);
        assert_eq!(mid[1], 64.5 + f64::from(0.2125f32));
        assert_eq!(mid[1].floor(), 64.0);
        assert_eq!(falling.light_probe(1.0)[1].floor(), 65.0);
        // Across x and z too, not just down.
        let sliding = ItemEntity {
            position: Vec3::new(1.5, 64.0, 0.5),
            previous: Vec3::new(0.5, 64.0, 0.5),
            ..item(64.0, 64.0)
        };
        assert!((sliding.light_probe(0.5)[0] - 1.0).abs() < 1e-9);
    }

    /// `EntityRenderer.getBlockLightLevel` is `isOnFire() ? 15 : the level's
    /// block light`, and the sky light is never overridden. A dropped item was
    /// drawn at the level's block light while it burned.
    #[test]
    fn a_burning_item_is_drawn_at_full_block_light() {
        let light = |sky: u8, block: u8| (sky << 4) | block;
        let cold = item(64.0, 64.0);
        assert_eq!(cold.render_light(light(15, 0)), (15 * 16) as u32);
        assert_eq!(cold.render_light(light(0, 9)), ((9 * 16) << 8) as u32);
        let burning = ItemEntity {
            fire_ticks: 160,
            ..item(64.0, 64.0)
        };
        // Daylight, dark block: the block light goes to 15, the sky stays.
        assert_eq!(
            burning.render_light(light(15, 0)),
            ((15 * 16) | ((15 * 16) << 8)) as u32
        );
        // A dark cave: 15 block light, still no invented sky light.
        assert_eq!(burning.render_light(light(0, 0)), ((15 * 16) << 8) as u32);
    }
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

/// The stand's view of the shared inside walk (`Entity.checkInsideBlocks`): only the blocks
/// that make it stuck act on it here.
struct StandInside<'a> {
    stand: &'a mut ArmorStand,
    world: &'a World,
    facts: &'a BlockFacts,
    feet_in_snow: bool,
}
impl crate::block_contact::InsideWalk for StandInside<'_> {
    type Error = std::convert::Infallible;
    fn bounds_at(&self, at: Vec3) -> Aabb {
        self.stand.bounds_at(at)
    }
    fn is_alive(&self) -> bool {
        true
    }
    fn block(&self, at: BlockPos) -> horizon_world::registry::BlockStateId {
        self.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        matches!(
            &*self.facts.get(state).name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: BlockPos,
    ) -> crate::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the stand: what it can meet
        // here is powder snow (its falling shape) and the whole block
        // otherwise; the facts carry no state properties, so the shapes
        // that read one (the cauldron levels, a tripwire's attached flag)
        // fall back to their defaults, which no stand contact reads.
        crate::block_contact::entity_inside_shape(
            &self.facts.get(state).name,
            &horizon_world::block_state_properties::BlockProperties::default(),
            self.stand.enchantment_fall_distance,
            at,
        )
    }
    fn entity_inside(
        &mut self,
        _at: BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        _precise: bool,
        _effects: &mut mod_api::InsideEffects,
    ) -> Result<(), Self::Error> {
        let stuck = match &*self.facts.get(state).name {
            "minecraft:cobweb" => Vec3::new(0.25, f64::from(0.05_f32), 0.25),
            "minecraft:powder_snow" if self.feet_in_snow => {
                Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))
            }
            _ => return Ok(()),
        };
        self.stand.stuck = stuck;
        self.stand.enchantment_fall_distance = 0.0;
        Ok(())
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
mod orb_lava_tests {
    use super::*;

    fn with_fixture(
        mut f: impl FnMut(
            &mut World,
            &BlockFacts,
            &BlockCollisionRegistry<'_>,
            &crate::motion::FluidResources,
            &crate::assets::Assets,
        ),
    ) {
        let Some(v) = crate::test_fixtures::vanilla() else {
            eprintln!("orb lava fixture unavailable: prepared resources missing");
            return;
        };
        let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
        let fluids = crate::motion::FluidResources::new(assets, facts).unwrap();
        let collision = &v.collision;
        let mut world = World::test_scene(assets, render, 3).unwrap();
        f(&mut world, facts, collision, &fluids, assets);
    }

    fn sample_orb(at: Vec3, health: i32) -> ExperienceOrb {
        ExperienceOrb {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            id: 1,
            position: at,
            previous: at,
            velocity: Vec3::ZERO,
            value: 1,
            age: 0,
            on_ground: false,
            support: Default::default(),
            count: 1,
            ticks: 0,
            health,
            air: 300,
            following: None,
            first_tick: false,
            fire_ticks: 0,
            size_answer: None,
        }
    }

    /// `ExperienceOrb.tick`'s client prologue: a fresh client orb's first tick
    /// only clears `firstTick` — it does not move, age or take gravity — while
    /// the second client tick and a server orb's first tick run in full.
    #[test]
    #[ignore = "daily"]
    fn a_client_orbs_first_tick_only_clears_first_tick() {
        with_fixture(|world, facts, collision, fluids, _assets| {
            let tick = |orb: &mut ExperienceOrb, server: bool| {
                orb.tick(
                    world,
                    facts,
                    collision,
                    None,
                    server,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |_, _| {},
                )
            };
            let at = Vec3::new(20.5, 5.0, 20.5);
            let mut orb = ExperienceOrb::new(1, at, Vec3::ZERO, 1);
            assert!(orb.first_tick);
            assert!(tick(&mut orb, false), "the orb stays");
            assert!(!orb.first_tick, "the prologue only clears the flag");
            assert_eq!(orb.position, at);
            assert_eq!(orb.velocity, Vec3::ZERO);
            assert_eq!((orb.age, orb.ticks), (0, 0));
            // The second client tick is full: gravity 0.03, then the air drag.
            tick(&mut orb, false);
            assert_eq!(orb.age, 1);
            assert!(
                (orb.velocity.y + 0.03 * f64::from(0.98_f32)).abs() < 1.0e-12,
                "{}",
                orb.velocity.y
            );
            assert!(orb.position.y < at.y, "{}", orb.position.y);
            // A server orb's first tick is full from the start.
            let mut server_orb = ExperienceOrb::new(2, at, Vec3::ZERO, 1);
            tick(&mut server_orb, true);
            assert!(!server_orb.first_tick);
            assert_eq!(server_orb.age, 1);
            assert!(
                (server_orb.velocity.y + 0.03 * f64::from(0.98_f32)).abs() < 1.0e-12,
                "{}",
                server_orb.velocity.y
            );
        });
    }

    /// `ExperienceOrb.tick` applies the blocks' effects after its move and before its drag,
    /// a bubble column's among them: an orb at rest in a column over soul sand rises 5e-4
    /// (the water's buoyancy), then the column adds 0.06 and the drag keeps 0.98 of it
    /// (vanilla 26.3: Motion y 0.05929000117721967 after the first tick). Over magma it
    /// drags down instead.
    #[test]
    #[ignore = "daily"]
    fn an_orb_in_a_bubble_column_is_lifted_or_dragged() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let registry = assets.registry;
            for (floor, drag, up) in [
                ("minecraft:soul_sand", "false", true),
                ("minecraft:magma_block", "true", false),
            ] {
                let mut column = registry
                    .state(registry.default_state("minecraft:bubble_column").unwrap())
                    .unwrap()
                    .clone();
                column.properties.insert("drag".into(), drag.into());
                let column = registry.id(&column).unwrap();
                world
                    .set(20, 3, 20, registry.default_state(floor).unwrap())
                    .unwrap();
                for y in 4..8 {
                    world.set(20, y, 20, column).unwrap();
                }
                let mut orb = sample_orb(Vec3::new(20.5, 5.0, 20.5), 5);
                orb.tick_among(
                    world,
                    facts,
                    collision,
                    None,
                    true,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |_, _| {},
                    &[],
                );
                if up {
                    assert!(
                        (orb.velocity.y - 0.05929000117721967).abs() < 1.0e-9,
                        "lifted: {}",
                        orb.velocity.y
                    );
                } else {
                    assert!(orb.velocity.y < -0.02, "dragged: {}", orb.velocity.y);
                }
            }
        });
    }

    /// `Entity.applyEffectsFromBlocks` walks the tick's move: an orb that starts in a bubble
    /// column and leaves it sideways in one tick still takes the column's last lift.
    #[test]
    #[ignore = "daily"]
    fn an_orb_leaving_a_bubble_column_sideways_takes_its_last_lift() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let registry = assets.registry;
            let mut column = registry
                .state(registry.default_state("minecraft:bubble_column").unwrap())
                .unwrap()
                .clone();
            column.properties.insert("drag".into(), "false".into());
            let column = registry.id(&column).unwrap();
            world
                .set(
                    20,
                    3,
                    20,
                    registry.default_state("minecraft:soul_sand").unwrap(),
                )
                .unwrap();
            for y in 4..8 {
                world.set(20, y, 20, column).unwrap();
            }
            let mut orb = sample_orb(Vec3::new(20.5, 5.0, 20.5), 5);
            orb.velocity = Vec3::new(1.0, 0.0, 0.0);
            orb.tick_among(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
                &[],
            );
            assert!(
                orb.position.x - 0.25 > 21.0,
                "clear of the column: {:?}",
                orb.position
            );
            assert!(orb.velocity.y > 0.05, "the last lift: {}", orb.velocity.y);
        });
    }

    /// `Entity.applyEffectsFromBlocks` walks the blocks the box sweeps, not the box around
    /// the whole move: an orb moving diagonally past a submerged column that lies inside that
    /// box but off its path takes no lift and keeps its fall.
    #[test]
    #[ignore = "daily"]
    fn an_orb_moving_diagonally_past_a_bubble_column_is_not_pushed() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let registry = assets.registry;
            let mut column = registry
                .state(registry.default_state("minecraft:bubble_column").unwrap())
                .unwrap()
                .clone();
            column.properties.insert("drag".into(), "false".into());
            let column = registry.id(&column).unwrap();
            world
                .set(
                    21,
                    3,
                    23,
                    registry.default_state("minecraft:soul_sand").unwrap(),
                )
                .unwrap();
            for y in 4..7 {
                world.set(21, y, 23, column).unwrap();
            }
            world
                .set(
                    21,
                    7,
                    23,
                    registry.default_state("minecraft:water").unwrap(),
                )
                .unwrap();
            let mut orb = sample_orb(Vec3::new(20.5, 5.0, 20.5), 5);
            orb.velocity = Vec3::new(3.0, 0.0, 3.0);
            let (_, step) = orb.tick_among(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
                &[],
            );
            assert!(orb.position.x > 23.0, "it went past: {:?}", orb.position);
            assert!(orb.velocity.y < 0.0, "no lift: {}", orb.velocity.y);
            assert!(!step.reset_fall, "the fall is kept");
        });
    }

    /// The walk follows Entity.move's axis-ordered path, as the lava contact does: an orb
    /// moving (3, 0, 3) goes along x first, so a submerged column at (22, 20) on that leg
    /// lifts it and resets its fall although the straight diagonal misses it.
    #[test]
    #[ignore = "daily"]
    fn an_orb_crossing_a_bubble_column_on_its_x_leg_is_pushed() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let registry = assets.registry;
            let mut column = registry
                .state(registry.default_state("minecraft:bubble_column").unwrap())
                .unwrap()
                .clone();
            column.properties.insert("drag".into(), "false".into());
            let column = registry.id(&column).unwrap();
            world
                .set(
                    22,
                    3,
                    20,
                    registry.default_state("minecraft:soul_sand").unwrap(),
                )
                .unwrap();
            for y in 4..7 {
                world.set(22, y, 20, column).unwrap();
            }
            world
                .set(
                    22,
                    7,
                    20,
                    registry.default_state("minecraft:water").unwrap(),
                )
                .unwrap();
            let mut orb = sample_orb(Vec3::new(20.5, 5.0, 20.5), 5);
            orb.velocity = Vec3::new(3.0, 0.0, 3.0);
            let (_, step) = orb.tick_among(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
                &[],
            );
            assert!(orb.position.z > 23.0, "it went past: {:?}", orb.position);
            assert!(
                orb.velocity.y > 0.0,
                "the column's lift: {}",
                orb.velocity.y
            );
            assert!(step.reset_fall, "the column resets the fall");
        });
    }

    /// `BubbleColumnBlock.entityInside` acts only on a precise visit: a column cell the final
    /// box meets (or any on a long move). An orb rising 0.06 out of the lower of two column
    /// cells it spans is pushed once, by the cell it ends in (vanilla 26.3 hand row 995401:
    /// Motion y 0.11760000097453592 on that tick, not 0.1764).
    #[test]
    #[ignore = "daily"]
    fn an_orb_rising_out_of_a_column_cell_is_pushed_by_the_cell_it_ends_in() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let registry = assets.registry;
            let mut column = registry
                .state(registry.default_state("minecraft:bubble_column").unwrap())
                .unwrap()
                .clone();
            column.properties.insert("drag".into(), "false".into());
            let column = registry.id(&column).unwrap();
            world
                .set(
                    20,
                    3,
                    20,
                    registry.default_state("minecraft:soul_sand").unwrap(),
                )
                .unwrap();
            for y in 4..8 {
                world.set(20, y, 20, column).unwrap();
            }
            let mut orb = sample_orb(Vec3::new(20.5, 4.96, 20.5), 5);
            orb.velocity = Vec3::new(0.0, 0.06, 0.0);
            orb.tick_among(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |_, _| {},
                &[],
            );
            assert!(
                orb.position.y > 5.0,
                "it left the lower cell: {:?}",
                orb.position
            );
            assert!(
                (orb.velocity.y - 0.11760000097453592).abs() < 1.0e-6,
                "one push: {}",
                orb.velocity.y
            );
        });
    }

    /// `Entity.baseTick`: a server orb with `remainingFireTicks > 0` is hurt for
    /// 1 on every tick where the counter is a multiple of 20, and the counter
    /// drops by 1 each tick. `Fire: 100` meets that at 100, 80, 60, 40 and 20,
    /// so the five health are gone on the 81st tick, with 19 fire ticks left.
    /// A client copy only clears the fire; a fire-free orb stays at 5 health,
    /// and a saved `Fire:-5s` is back to 0 after one server tick.
    #[test]
    #[ignore = "daily"]
    fn a_burning_server_orb_is_hurt_every_twenty_ticks_and_burns_out() {
        with_fixture(|world, facts, collision, fluids, _| {
            let at = Vec3::new(20.5, 6.0, 20.5);
            let tick = |orb: &mut ExperienceOrb, server: bool| {
                orb.tick(
                    world,
                    facts,
                    collision,
                    None,
                    server,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |_, _| {},
                )
            };
            let mut orb = sample_orb(at, 5);
            orb.fire_ticks = 100;
            let mut health = Vec::new();
            for n in 1..=81 {
                let stays = tick(&mut orb, true);
                if n == 1 || n == 21 || n == 41 || n == 61 {
                    health.push((n, orb.fire_ticks, orb.health, stays));
                }
                assert_eq!(stays, n < 81, "tick {n}");
            }
            assert_eq!(
                health,
                [
                    (1, 99, 4, true),
                    (21, 79, 3, true),
                    (41, 59, 2, true),
                    (61, 39, 1, true)
                ]
            );
            assert_eq!((orb.health, orb.fire_ticks), (0, 19));
            let mut client = sample_orb(at, 5);
            client.fire_ticks = 100;
            assert!(tick(&mut client, false));
            assert_eq!((client.health, client.fire_ticks), (5, 0));
            let mut cool = sample_orb(at, 5);
            cool.fire_ticks = -5;
            for _ in 0..40 {
                assert!(tick(&mut cool, true));
            }
            assert_eq!((cool.health, cool.fire_ticks), (5, 0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_orb_takes_lava_damage_after_moving_and_discards_at_zero() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let lava = assets.registry.default_state("minecraft:lava").unwrap();
            world.set(20, 4, 20, lava).unwrap();
            let at = Vec3::new(20.5, 4.1, 20.5);
            let mut orb = sample_orb(at, 5);
            let mut client = orb.clone();
            for expected_age in 1..=2 {
                assert!(client.tick(
                    world,
                    facts,
                    collision,
                    None,
                    false,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |_, _| {}
                ));
                assert_eq!((client.health, client.age), (5, expected_age));
            }
            let mut sounds = Vec::new();
            assert!(orb.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert_eq!((orb.health, orb.age), (1, 1));
            assert_eq!(sounds.len(), 1);
            sounds.clear();
            assert!(!orb.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.0,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert_eq!((orb.health, orb.age), (-3, 2));
            assert_eq!(sounds.len(), 1);
        });
    }

    /// An `Invulnerable` orb refuses its burn too (`ExperienceOrb.hurtServer`'s
    /// `isInvulnerableToBase`): the 20th tick asks the hook for `on_fire`, and a
    /// refusal keeps the health while the fire burns on.
    #[test]
    #[ignore = "daily"]
    fn an_invulnerable_orb_keeps_its_health_on_fire() {
        with_fixture(|world, facts, collision, fluids, _| {
            for refuses in [true, false] {
                let mut orb = sample_orb(Vec3::new(20.5, 30.0, 20.5), 5);
                orb.fire_ticks = 20;
                let mut asked = Vec::new();
                orb.tick_among_with_hook(
                    world,
                    facts,
                    collision,
                    None,
                    true,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    Some(&mut |_, _| {}),
                    &[],
                    None,
                    &mut |_, damage| {
                        asked.push(damage.to_string());
                        refuses
                    },
                );
                assert_eq!(asked, ["minecraft:on_fire"]);
                assert_eq!(orb.health, if refuses { 5 } else { 4 });
                assert_eq!(orb.fire_ticks, 19);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_invulnerable_orb_keeps_its_health_and_makes_no_lava_sound() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let lava = assets.registry.default_state("minecraft:lava").unwrap();
            world.set(20, 4, 20, lava).unwrap();
            let mut orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
            let mut sounds = 0;
            let mut calls = 0;
            assert!(
                orb.tick_among_with_hook(
                    world,
                    facts,
                    collision,
                    None,
                    true,
                    &mut || 0.0,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    Some(&mut |_, _| sounds += 1),
                    &[],
                    None,
                    &mut |_, damage| {
                        assert_eq!(damage, "minecraft:lava");
                        calls += 1;
                        true
                    },
                )
                .0
            );
            assert_eq!(orb.health, 5);
            assert_eq!(calls, 1);
            // Entity.lavaHurt plays the burn (and draws its pitch) only for a
            // hurt hurtServer took.
            assert_eq!(sounds, 0);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn legacy_orb_in_air_or_water_or_non_lava_does_not_play_sound_or_consume_random() {
        with_fixture(|world, facts, collision, fluids, assets| {
            // Air scenario
            {
                let mut orb_air = sample_orb(Vec3::new(20.5, 6.0, 20.5), 5);
                let mut draws = 0;
                let mut next_float = || {
                    draws += 1;
                    0.5
                };
                let mut sounds = Vec::new();
                assert!(orb_air.tick(
                    world,
                    facts,
                    collision,
                    None,
                    true,
                    &mut next_float,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |pos, pitch| sounds.push((pos, pitch)),
                ));
                assert!(sounds.is_empty(), "orb in air must not play burn sound");
                assert_eq!(
                    draws, 0,
                    "orb in air must not consume random float for lava"
                );
                assert_eq!(orb_air.health, 5);
            }

            // Water scenario
            {
                let water = assets.registry.default_state("minecraft:water").unwrap();
                world.set(20, 4, 20, water).unwrap();
                let mut orb_water = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
                let mut draws = 0;
                let mut next_float = || {
                    draws += 1;
                    0.5
                };
                let mut sounds = Vec::new();
                assert!(orb_water.tick(
                    world,
                    facts,
                    collision,
                    None,
                    true,
                    &mut next_float,
                    None,
                    fluids,
                    crate::test_resources::server_loop_context(),
                    &mut |pos, pitch| sounds.push((pos, pitch)),
                ));
                assert!(sounds.is_empty(), "orb in water must not play burn sound");
                assert_eq!(
                    draws, 0,
                    "orb in water must not consume random float for lava"
                );
                assert_eq!(orb_water.health, 5);
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn negative_case_non_contact_or_client_orb_does_not_play_burn_sound() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let lava = assets.registry.default_state("minecraft:lava").unwrap();
            world.set(20, 4, 20, lava).unwrap();

            // Distant orb (no contact)
            let mut orb_away = sample_orb(Vec3::new(22.5, 4.1, 22.5), 5);
            let mut draws = 0;
            let mut next_float = || {
                draws += 1;
                0.5
            };
            let mut sounds = Vec::new();
            assert!(orb_away.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut next_float,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert!(
                sounds.is_empty(),
                "non-contact orb must not play burn sound"
            );
            assert_eq!(draws, 0, "non-contact orb must not consume random float");
            assert_eq!(orb_away.health, 5);

            // Client orb in lava (server = false)
            let mut client_orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
            sounds.clear();
            assert!(client_orb.tick(
                world,
                facts,
                collision,
                None,
                false,
                &mut || 0.5,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert!(
                sounds.is_empty(),
                "client orb in lava must not play burn sound"
            );
            assert_eq!(client_orb.health, 5);

            // A loaded zero-health orb survives in air until lava actually damages it (vanilla
            // checks health only inside `ExperienceOrb.hurtServer`).
            let mut zero_health_air = sample_orb(Vec3::new(22.5, 4.1, 22.5), 0);
            sounds.clear();
            let mut air_draws = 0;
            let discarded_in_air = zero_health_air.apply_lava_contact_damage(
                world,
                fluids,
                Vec3::ZERO,
                &mut || {
                    air_draws += 1;
                    0.5
                },
                &mut |pos, pitch| sounds.push((pos, pitch)),
            );
            assert!(
                !discarded_in_air,
                "zero-health orb in air survives until damaged"
            );
            assert!(
                sounds.is_empty(),
                "zero-health orb in air must not play burn sound"
            );
            assert_eq!(
                air_draws, 0,
                "zero-health orb in air must not consume random float"
            );

            // Once lava contacts a zero-health orb, hurt() discards it and plays the burn sound.
            let mut zero_health_lava = sample_orb(Vec3::new(20.5, 4.1, 20.5), 0);
            sounds.clear();
            let mut lava_draws = 0;
            let discarded_in_lava = zero_health_lava.apply_lava_contact_damage(
                world,
                fluids,
                Vec3::ZERO,
                &mut || {
                    lava_draws += 1;
                    0.5
                },
                &mut |pos, pitch| sounds.push((pos, pitch)),
            );
            assert!(
                discarded_in_lava,
                "zero-health orb in lava is discarded on contact damage"
            );
            assert_eq!(sounds.len(), 1, "lava contact plays burn sound");
            assert_eq!(lava_draws, 1, "lava contact consumes one random float");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn positive_case_server_orb_in_lava_plays_generic_burn_sound() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let lava = assets.registry.default_state("minecraft:lava").unwrap();
            world.set(20, 4, 20, lava).unwrap();

            let at = Vec3::new(20.5, 4.1, 20.5);
            let mut orb = sample_orb(at, 5);
            let mut sounds = Vec::new();
            let float_val = 0.35_f32;
            let stays = orb.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut || float_val,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            );
            assert!(stays, "orb survives first contact with 1 HP");
            assert_eq!(orb.health, 1);
            assert_eq!(sounds.len(), 1, "exactly one burn sound played");
            let expected_pitch = 2.0_f32 + float_val * 0.4_f32;
            assert!((sounds[0].1 - expected_pitch).abs() < 1e-6);
            assert_eq!(
                sounds[0].0,
                [orb.position.x, orb.position.y, orb.position.z]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn boundary_case_surviving_and_discarding_and_multi_contact_in_one_tick() {
        with_fixture(|world, facts, collision, fluids, assets| {
            let lava = assets.registry.default_state("minecraft:lava").unwrap();
            world.set(20, 4, 20, lava).unwrap();

            // 1. Surviving at 1 HP vs discarding at <= 0 HP
            let mut orb = sample_orb(Vec3::new(20.5, 4.1, 20.5), 5);
            let mut sounds = Vec::new();

            // Tick 1: 5 HP -> 1 HP (survives)
            assert!(orb.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.1,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert_eq!(orb.health, 1);
            assert_eq!(sounds.len(), 1);
            assert!((sounds[0].1 - (2.0 + 0.1 * 0.4)).abs() < 1e-6);

            // Tick 2: 1 HP -> -3 HP (discarded)
            sounds.clear();
            assert!(!orb.tick(
                world,
                facts,
                collision,
                None,
                true,
                &mut || 0.9,
                None,
                fluids,
                crate::test_resources::server_loop_context(),
                &mut |pos, pitch| sounds.push((pos, pitch)),
            ));
            assert_eq!(orb.health, -3);
            assert_eq!(sounds.len(), 1);
            assert!((sounds[0].1 - (2.0 + 0.9 * 0.4)).abs() < 1e-6);

            // 2. Multiple lava contacts in a single tick
            world.set(21, 4, 20, lava).unwrap();
            let mut multi_orb = sample_orb(Vec3::new(21.5, 4.1, 20.5), 5);
            multi_orb.previous = Vec3::new(19.8, 4.1, 20.5);
            let wanted = Vec3::new(1.7, 0.0, 0.0);
            let mut float_draws = vec![0.2_f32, 0.8_f32];
            let mut multi_sounds = Vec::new();
            let discarded = multi_orb.apply_lava_contact_damage(
                world,
                fluids,
                wanted,
                &mut || float_draws.remove(0),
                &mut |pos, pitch| multi_sounds.push((pos, pitch)),
            );
            assert!(discarded, "orb is discarded after two contacts");
            assert_eq!(multi_orb.health, -3);
            assert_eq!(multi_sounds.len(), 2, "both contacts triggered burn sound");
            assert!((multi_sounds[0].1 - (2.0 + 0.2 * 0.4)).abs() < 1e-6);
            assert!((multi_sounds[1].1 - (2.0 + 0.8 * 0.4)).abs() < 1e-6);
        });
    }
}

/// Lava fluid has a height; a cauldron uses its filled collision shape.
enum OrbLava {
    Fluid(f64),
    Cauldron,
}

/// `Entity.checkInsideBlocks`: count each lava contact once along the
/// axis-ordered move and report whether a cauldron queued ignition.
fn orb_lava_contacts(
    dims: crate::pose::Dimensions,
    from: Vec3,
    to: Vec3,
    wanted: Vec3,
    mut lava: impl FnMut(BlockPos) -> Option<OrbLava>,
) -> (usize, bool) {
    let mut cauldron = false;
    let hits = orb_inside_blocks(dims, from, to, wanted, |p, start, end, _| {
        let height = match lava(p) {
            None => return false,
            Some(OrbLava::Cauldron) => {
                let inside = touches_lava_cauldron(p, dims.bounds(start), end.subtract(start));
                cauldron |= inside;
                return inside;
            }
            Some(OrbLava::Fluid(height)) => height,
        };
        let min = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let fluid = Aabb::new(min, min.add_vector(Vec3::new(1.0, height, 1.0)));
        dims.bounds(start)
            .collided_along_vector(end.subtract(start), &[fluid])
    });
    (hits, cauldron)
}

/// `Entity.checkInsideBlocks` over an orb's move as vanilla walks it: the blocks the box
/// sweeps along Entity.move's axis-ordered path (`Direction.axisStepOrder` of `wanted`, the
/// uncollided movement), sixteen iterations in all, and the final box once more when they
/// run out. `inside(block, leg start, leg end, precise)` is asked for each block the walk
/// reaches that is not counted yet; a block it answers true for is counted once. `precise` is
/// vanilla's `isPrecise`: the leg's final box meets the block, or the leg is a block long or
/// more. Returns the count. The lava contact and the bubble-column push both walk it, so they
/// reach the same blocks.
fn orb_inside_blocks(
    dims: crate::pose::Dimensions,
    from: Vec3,
    to: Vec3,
    wanted: Vec3,
    mut inside: impl FnMut(BlockPos, Vec3, Vec3, bool) -> bool,
) -> usize {
    let delta = to.subtract(from);
    let mut visited = std::collections::HashSet::new();
    let mut contacts = 0;
    let mut remaining = 16;
    let mut segment = |start: Vec3, end: Vec3, budget: i32| {
        let mut iterations = 0;
        let epsilon = f64::from(1.0e-5_f32);
        let target = dims
            .bounds(end)
            .deflate(Vec3::new(epsilon, epsilon, epsilon));
        // Mth.square(0.9999900000002526): a long leg makes every block it crosses precise.
        let far = 0.999_990_000_000_252_6_f64;
        let moved_far = start.distance_squared(end) > far * far;
        let _ = horizon_core::geometry::sweep_intersected_blocks(
            start,
            end,
            target,
            1_000_000,
            |p, step| {
                if step >= budget {
                    return false;
                }
                iterations = step;
                if visited.contains(&p) {
                    return true;
                }
                let precise = moved_far || target.intersects(Aabb::block(p));
                if inside(p, start, end, precise) {
                    visited.insert(p);
                    contacts += 1;
                }
                true
            },
        );
        iterations + 1
    };
    if delta.length_squared() > 0.0 {
        // Direction.axisStepOrder uses the original, uncollided movement.
        let order = if wanted.x.abs() < wanted.z.abs() {
            [1, 2, 0]
        } else {
            [1, 0, 2]
        };
        let components = delta.components();
        let mut start = from;
        for axis in order {
            if components[axis] != 0.0 {
                let mut end = start.components();
                end[axis] += components[axis];
                let end = Vec3::new(end[0], end[1], end[2]);
                remaining -= segment(start, end, remaining);
                start = end;
            }
        }
    } else {
        remaining -= segment(from, to, remaining);
    }
    if remaining <= 0 {
        segment(to, to, 1);
    }
    contacts
}

#[cfg(test)]
mod orb_lava_shape_tests {
    use super::*;

    fn orb_dims() -> crate::pose::Dimensions {
        crate::pose::Dimensions::from_array([0.5, 0.5, 0.425])
    }

    fn contacts(from: Vec3, to: Vec3) -> usize {
        orb_lava_contacts(orb_dims(), from, to, to.subtract(from), |p| {
            (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Fluid(f64::from(8.0_f32 / 9.0)))
        })
        .0
    }

    #[test]
    fn lava_uses_the_swept_box_and_fluid_height_not_the_feet_block() {
        let side = Vec3::new(-0.2, 0.1, 0.5);
        assert_eq!(contacts(side, side), 1);
        let above = Vec3::new(0.5, 0.95, 0.5);
        assert_eq!(contacts(above, above), 0);
        let through = Vec3::new(-1.0, 0.1, 0.5);
        let end = Vec3::new(2.0, 0.1, 0.5);
        assert_eq!(contacts(through, end), 1);
        let away = Vec3::new(-1.0, 0.1, -1.0);
        assert_eq!(contacts(away, away), 0);
    }

    #[test]
    fn a_swept_cauldron_is_one_hit_even_across_two_legs() {
        let start = Vec3::new(-1.0, 0.5, 0.5);
        let end = Vec3::new(0.5, 0.5, 1.5);
        let contacts = orb_lava_contacts(orb_dims(), start, end, end.subtract(start), |p| {
            (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Cauldron)
        });
        assert_eq!(contacts, (1, true));
    }

    #[test]
    fn axis_segments_do_not_damage_twice_for_the_same_lava_cell() {
        let from = Vec3::new(0.1, 0.1, 0.1);
        let to = Vec3::new(0.7, 0.2, 0.7);
        assert_eq!(contacts(from, to), 1);
        assert_eq!(
            orb_lava_contacts(orb_dims(), from, to, Vec3::new(0.1, 0.1, 0.9), |p| {
                (p == BlockPos::new(0, 0, 0)).then_some(OrbLava::Fluid(1.0))
            }),
            (1, false)
        );
    }

    #[test]
    fn an_eye_height_override_keeps_a_painting_clear_of_its_support() {
        let mut painting = Painting {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 1,
            pos: [0; 3],
            facing: 0,
            variant: "minecraft:kebab".into(),
            width: 1,
            height: 1,
            check_interval: 0,
            size_answer: None,
        };
        painting.size_answer = Some(crate::pose::SizeAnswer {
            pose: mod_api::Pose::Standing,
            vanilla: painting.vanilla_dims(),
            size: Some([0.5, 0.5, 0.125]),
        });
        assert_eq!(painting.eye_height(), 0.125);
        assert_eq!(painting.bounds(), ([0.0; 3], [1.0, 1.0, 0.0625]));
    }

    #[test]
    fn entity_size_answer_resizes_non_mob_entities_and_reverts_when_vanilla_changes() {
        use crate::pose::SizeAnswer;
        use crate::projectiles::{Projectile, ProjectileKind};

        let doubled = |vanilla: [f32; 3]| {
            Some(SizeAnswer {
                pose: mod_api::Pose::Standing,
                vanilla,
                size: Some([vanilla[0] * 2.0, vanilla[1] * 2.0, vanilla[2]]),
            })
        };

        let mut item = ItemEntity {
            on_ground: true,
            random: EntityRandom::own(crate::random_source::entity()),
            ..dropped_item(Vec3::ZERO, ItemStack::new("minecraft:stone", 1))
        };
        let item_v = item.vanilla_dims();
        item.size_answer = doubled(item_v);
        assert!((item.bounds().size().x - f64::from(item_v[0] * 2.0)).abs() < 1e-6);

        let mut orb = ExperienceOrb {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            id: 2,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::ZERO,
            value: 1,
            age: 0,
            on_ground: true,
            count: 1,
            ticks: 0,
            health: 5,
            air: 300,
            no_gravity: false,
            following: None,
            first_tick: false,
            fire_ticks: 0,
            fall_distance: 0.0,
            support: Default::default(),
            size_answer: None,
        };
        let orb_v = orb.vanilla_dims();
        orb.size_answer = doubled(orb_v);
        assert!((orb.bounds().size().x - f64::from(orb_v[0] * 2.0)).abs() < 1e-6);

        let mut proj = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        let proj_v = proj.vanilla_dims();
        proj.size_answer = doubled(proj_v);
        assert!((proj.bounds().size().x - f64::from(proj_v[0] * 2.0)).abs() < 1e-6);

        // Armor stand reverts to new vanilla size when `small` changes.
        let mut stand = ArmorStand::new(3, Vec3::ZERO, 0.0);
        let stand_v = stand.vanilla_dims();
        stand.size_answer = doubled(stand_v);
        assert!((stand.bounds().size().y - f64::from(stand_v[1] * 2.0)).abs() < 1e-6);
        stand.small = true;
        let small_v = stand.vanilla_dims();
        assert!((stand.bounds().size().y - f64::from(small_v[1])).abs() < 1e-6);
    }
}

#[cfg(test)]
mod lava_cauldron_probe_tests {
    use super::*;
    use horizon_core::nbt::{Compound, JavaString, Tag};

    fn probe_registry() -> horizon_world::registry::BlockRegistry {
        let state = |name: &str| {
            let mut map = Compound::new();
            map.insert(JavaString::from("id"), Tag::String(name.into()));
            Tag::Compound(map)
        };
        horizon_world::registry::BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    [
                        state("minecraft:air"),
                        state("minecraft:stone"),
                        state("minecraft:lava_cauldron"),
                    ]
                    .into(),
                ),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                    ("minecraft:lava_cauldron", Tag::Int(2)),
                ]),
            ),
        ]))
        .unwrap()
    }

    fn probe_world(registry: &horizon_world::registry::BlockRegistry) -> World {
        let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        world
            .set(
                0,
                64,
                0,
                registry.default_state("minecraft:lava_cauldron").unwrap(),
            )
            .unwrap();
        world
    }

    /// Facts for `probe_registry`'s states, in its order, so the contact bits
    /// lava_cauldron_contacts reads off them match the registry's ids.
    fn probe_facts() -> BlockFacts {
        use std::sync::Arc;
        let sound: Arc<str> = Arc::from("");
        let template = crate::blocks::StateFacts {
            name: Arc::from("minecraft:air"),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: true,
            shape_occlusion: false,
            can_occlude: false,
            solid_render: false,
            hardness: 0.0,
            requires_tool: false,
            replaceable: true,
            random_ticks: false,
            block_entity: false,
            render_shape: crate::blocks::RenderShape::Model,
            destroy_overlay: false,
            full_collision: false,
            friction: 0.6,
            explosion_resistance: 0.0,
            item: Arc::from("minecraft:air"),
            pick_item: Arc::from("minecraft:air"),
            sounds: crate::blocks::Sounds {
                volume: 1.0,
                pitch: 1.0,
                break_sound: sound.clone(),
                step: sound.clone(),
                place: sound.clone(),
                hit: sound.clone(),
                fall: sound,
            },
            fluid: crate::blocks::Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            outline_offset: false,
            spawn_terrain_particles: true,
            legacy_solid: false,
            sturdy_full: 0,
            classes: Arc::from([]),
            outline: Arc::from([]),
            outline_edges: Arc::from([]),
            map_color: 0,
        };
        BlockFacts {
            states: [
                "minecraft:air",
                "minecraft:stone",
                "minecraft:lava_cauldron",
            ]
            .into_iter()
            .map(|name| {
                let mut state = template.clone();
                state.name = Arc::from(name);
                state.item = Arc::from(name);
                state.pick_item = Arc::from(name);
                state
            })
            .collect(),
            contacts: Default::default(),
            air: horizon_world::registry::BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
        }
    }

    fn entity_box(center_x: f64, feet_y: f64, center_z: f64, w: f64, h: f64) -> Aabb {
        Aabb::new(
            Vec3::new(center_x - w / 2.0, feet_y, center_z - w / 2.0),
            Vec3::new(center_x + w / 2.0, feet_y + h, center_z + w / 2.0),
        )
    }

    #[test]
    fn probe_chicken_positions() {
        let registry = probe_registry();
        let facts = probe_facts();
        let world = probe_world(&registry);
        let chicken = |cx: f64, fy: f64, cz: f64| entity_box(cx, fy, cz, 0.3, 0.7);
        let cases = [
            ("golem inside", entity_box(0.5, 64.0, 0.5, 1.4, 2.7), 1),
            ("chicken inside", chicken(0.5, 64.25, 0.5), 1),
            ("chicken at bottom", chicken(0.5, 64.0, 0.5), 1),
            ("chicken on top", chicken(0.5, 65.0, 0.5), 0),
            ("chicken above", chicken(0.5, 65.5, 0.5), 0),
            ("touching east", chicken(1.15, 64.0, 0.5), 0),
            ("overlapping east", chicken(1.14, 64.0, 0.5), 1),
            ("outside east", chicken(1.20, 64.0, 0.5), 0),
            ("touching west", chicken(-0.15, 64.0, 0.5), 0),
            ("item inside", entity_box(0.5, 64.5, 0.5, 0.25, 0.25), 1),
        ];
        for (name, bounds, expected) in cases {
            // Pin the standalone scan still used by swept vehicle checks.
            assert_eq!(
                lava_cauldron_contacts(
                    &world,
                    &facts,
                    bounds,
                    crate::block_contact::contacts_around(&world, &facts, bounds),
                ),
                expected,
                "{name}"
            );
            // The fused item scan's cauldron count for `bounds`: blocks in
            // the deflated range passing the singular shape test.
            let epsilon = f64::from(1e-5_f32);
            let candidates = bounds.deflate(Vec3::new(epsilon, epsilon, epsilon));
            let (lo, hi) = (candidates.min_position(), candidates.max_position());
            let mut contacts = 0;
            for x in lo.x.floor_i32()..=hi.x.floor_i32() {
                for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                    for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                        if registry
                            .state(world.block(x, y, z))
                            .is_some_and(|s| s.name == "minecraft:lava_cauldron")
                            && lava_cauldron_contact(bounds, x, y, z)
                        {
                            contacts += 1;
                        }
                    }
                }
            }
            assert_eq!(contacts, expected, "{name}");
        }
    }
}
