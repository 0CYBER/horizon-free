//! Primed TNT (`PrimedTnt`): 80-tick fuse, gravity and drag, and the move and
//! effect rules of one tick. The `Game` side (priming, explosion, rendering)
//! stays in `horizon-client`.
use horizon_client::entity_rules::EntityRules;
use horizon_client::{Result, collisions::SceneCollisions, mobs::Who};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::EntityRandom,
};

#[derive(Clone, Debug)]
pub struct PrimedTnt {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// `Entity.yRot` and `xRot` (`/tp`, `/data get ... Rotation`).
    pub rotation: [f32; 2],
    /// When it joined its list (`horizon_client::join_seq`); set by the list.
    pub join: horizon_client::join_seq::JoinSeq,
    /// The entity id a server tracks it by (0 until it is tracked).
    pub id: u32,
    /// `Entity.random`, already advanced past the constructor UUID.
    pub random: EntityRandom,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    /// Ticks lived, independent of the initial or synchronized fuse.
    pub ticks: u32,
    pub fuse: i32,
    pub on_ground: bool,
    pub support: horizon_world::ground_support::GroundState,
    /// `Entity.fallDistance` (`fall_distance` in its save).
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: set by powder snow or a cobweb it is
    /// in, it scales the next move, which then starts from rest.
    pub stuck: Vec3,
    /// `Entity.wasTouchingWater`, from its last immersion update.
    pub in_water: bool,
    pub owner: Option<Who>,
    pub guest: Option<u32>,
    /// Player UUID captured before the priming guest can disconnect.
    pub primer: Option<u128>,
    /// `Entity.noGravity` (`NoGravity` in its save).
    pub no_gravity: bool,
    /// `PrimedTnt.explosionPower`: 4 by default, saved as `explosion_power`
    /// and clamped to 0..128 when read back.
    pub power: f32,
    /// `PrimedTnt.teleport`: set on the recreated entity, never saved to NBT.
    pub used_portal: bool,
    /// PrimedTnt.DATA_BLOCK_STATE_ID; None is the default TNT state.
    pub block_state: Option<horizon_world::registry::BlockStateId>,
    /// What `entity_size` answered for its standing pose and vanilla size (`EntityEvent.Size`):
    /// `dims` and `bounds` use it while it holds.
    pub size_answer: Option<horizon_client::pose::SizeAnswer>,
}
impl PrimedTnt {
    /// `PrimedTnt(EntityType, Level)`: `Entity` draws a UUID from the first two
    /// longs of its own random, even if a save or packet supplies another UUID.
    /// The push and any shortened fuse on block ignition use the level random.
    pub fn new_with_uuid(id: u32, position: Vec3) -> (Self, [i32; 4]) {
        let mut random = EntityRandom::own(horizon_client::random_source::entity());
        let uuid = horizon_client::save::insecure_uuid(&mut random);
        let tnt = Self {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id,
            random,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            ticks: 0,
            fuse: 80,
            on_ground: false,
            support: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            primer: None,
            no_gravity: false,
            power: 4.0,
            used_portal: false,
            block_state: None,
            size_answer: None,
        };
        (tnt, uuid)
    }

    /// The live state encoded for each existing save view.
    pub fn block_state_nbt(
        &self,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> horizon_core::nbt::Tag {
        self.block_state.map_or_else(
            || horizon_core::nbt::Tag::String("minecraft:tnt".into()),
            |state| horizon_client::entity_nbt::state_to_nbt(registry, state),
        )
    }

    /// `EntityTypes.TNT`'s `sized(0.98F, 0.98F)`, widened from the float.
    pub const SIZE: f64 = 0.98_f32 as f64;
    /// Vanilla `[width, height, eye_height]` (`EntityType.TNT`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        [Self::SIZE as f32, Self::SIZE as f32, 0.15_f32]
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
        f64::from(self.dims()[2])
    }
    pub fn bounds(&self) -> Aabb {
        let [w, height, _] = self.dims();
        let h = f64::from(w) / 2.0;
        Aabb::new(
            Vec3::new(self.position.x - h, self.position.y, self.position.z - h),
            Vec3::new(
                self.position.x + h,
                self.position.y + f64::from(height),
                self.position.z + h,
            ),
        )
    }
    /// `Entity.move`: a pending stuck multiplier is used up by the next move,
    /// which starts from rest. Returns it, for a move that scales its step by it.
    pub fn take_stuck(&mut self) -> Option<Vec3> {
        if self.stuck.length_squared() <= 1.0e-7 {
            return None;
        }
        self.velocity = Vec3::ZERO;
        Some(std::mem::replace(&mut self.stuck, Vec3::ZERO))
    }
    /// PowderSnowBlock.getCollisionShape: a top that holds it once it has
    /// fallen more than 2.5 blocks, read with [`Self::collision_context`].
    pub fn powder_snow_subject<'a>(
        &self,
        context: &'a horizon_world::native_load_context::LoopContext,
    ) -> horizon_client::collisions::PowderSnowSubject<'a> {
        horizon_client::collisions::PowderSnowSubject {
            fall_distance: self.fall_distance,
            ..Default::default()
        }
        .with_walkable(
            context,
            self.id,
            horizon_client::motion::powder_snow_walkable,
        )
    }
    pub fn collision_context(&self) -> horizon_world::collision_context::CollisionContext<'static> {
        horizon_world::collision_context::CollisionContext::for_entity(
            horizon_world::collision_context::CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: horizon_world::collision_context::EntityContextKind::Other,
                y: self.position.y,
                descending: false,
                main_hand: None,
            },
            false,
        )
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage` after inside effects.
    /// Water visited along the move also zeroes the current drop.
    pub fn check_fall_damage(
        &mut self,
        world: &horizon_client::world::World,
        facts: &horizon_client::blocks::BlockFacts,
        from: Vec3,
        original: Option<Vec3>,
    ) -> Option<f64> {
        let moved_y = self.position.y - from.y;
        if moved_y < 0.0 {
            self.fall_distance -= moved_y;
        }
        let movement = horizon_world::entity_move::MovementRecord {
            from,
            to: self.position,
            original,
        };
        let dims = horizon_client::pose::Dimensions::from_array(self.dims());
        if self.in_water
            || self.fall_distance != 0.0
                && horizon_client::block_contact::FallBreak::touches_water(
                    world,
                    facts,
                    movement,
                    |at| dims.bounds(at),
                )
        {
            self.fall_distance *= 0.0;
        }
        let landed = (self.on_ground && self.fall_distance > 0.0).then_some(self.fall_distance);
        if self.on_ground {
            self.fall_distance = 0.0;
        }
        landed
    }
    /// Entity.applyEffectsFromBlocks for a move from `from` to here
    /// (`original` the step it asked for, when the move was recorded): powder
    /// snow and cobwebs it went through make it stuck, a bubble column lifts or
    /// drags it, and slime it stands on slows it, first. Returns the columns it
    /// is at the top of, which send their surface particles.
    pub fn apply_effects_from_blocks(
        &mut self,
        world: &horizon_client::world::World,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        from: Vec3,
        original: Option<Vec3>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
    ) -> Vec<BlockPos> {
        if self.on_ground {
            // SlimeBlock.stepOn, before the blocks it is inside.
            let p = horizon_client::entities::body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.2,
            );
            let under = world.block(p.x, p.y, p.z);
            if &*facts.get(under).name == "minecraft:slime_block"
                && let Some(scale) = horizon_client::entities::slime_step_on_scale(self.velocity.y)
            {
                self.velocity.x *= scale;
                self.velocity.z *= scale;
            }
        }
        // Entity.checkInsideBlocks: a column pushes it from every block the
        // move went through, not only those its box ends in.
        let mut tops = Vec::new();
        let dims = horizon_client::pose::Dimensions::from_array(self.dims());
        // Only these act on TNT inside them: a move whose cells hold none is not swept.
        use horizon_items::blocks::contact::{BUBBLE_COLUMN, COBWEB, POWDER_SNOW};
        let near = horizon_client::block_contact::contacts_moving(
            world,
            facts,
            dims.bounds(from),
            dims.bounds(self.position),
        );
        if near & (BUBBLE_COLUMN | COBWEB | POWDER_SNOW) == 0 {
            return tops;
        }
        let effects = horizon_client::falling_block::apply_effects_from_blocks_of(
            horizon_client::falling_block::Effects {
                bounds: move |p| dims.bounds(p),
                from,
                to: self.position,
                original,
            },
            &mut self.velocity,
            &mut self.fall_distance,
            &mut tops,
            |p| {
                use horizon_client::falling_block::Inside;
                let state = world.block(p.x, p.y, p.z);
                // Plain air is none of them: the name and the column are not looked up.
                if state == world.air {
                    return Inside::Nothing;
                }
                match &*facts.get(state).name {
                    "minecraft:powder_snow" => Inside::PowderSnow,
                    "minecraft:cobweb" => Inside::Cobweb,
                    // `bubble_column_at` answers for no other block.
                    "minecraft:bubble_column" => horizon_client::motion::bubble_column_at(
                        world,
                        assets.registry,
                        facts,
                        collision,
                        p,
                    )
                    .map_or(Inside::Nothing, Inside::BubbleColumn),
                    _ => Inside::Nothing,
                }
            },
        );
        if let Some(multiplier) = effects.stuck {
            self.stuck = multiplier;
        }
        tops
    }
    pub fn tick(
        &mut self,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
    ) -> Result<Vec<BlockPos>> {
        self.tick_among(
            world,
            collision,
            assets,
            facts,
            fluids,
            context,
            border,
            blocks,
            &[],
        )
        .map(|(tops, _)| tops)
    }
    /// [`Self::tick`], its move also stopped by `entities`: the boxes of the
    /// entities that `canBeCollidedWith` it (`EntityGetter.getEntityCollisions`).
    /// Also gives the fall it landed with, if it landed after one.
    pub fn tick_among(
        &mut self,
        world: &horizon_client::world::World,
        collision: &horizon_world::block_collision::BlockCollisionRegistry<'_>,
        assets: &horizon_client::assets::Assets,
        facts: &horizon_client::blocks::BlockFacts,
        fluids: &horizon_client::motion::FluidResources,
        context: &horizon_world::native_load_context::LoopContext,
        border: Option<&horizon_core::geometry::border::BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        entities: &[Aabb],
    ) -> Result<(Vec<BlockPos>, Option<f64>)> {
        self.ticks += 1;
        self.previous = self.position;
        self.velocity.y -= self.get_gravity();
        let wanted = self.velocity;
        // The TNT's Entity.move goes through the move gate (arismoko/horizon#2414), armed
        // before the stuck multiplier of the move itself; PR 1a records the
        // movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            context,
            self.id,
            "minecraft:tnt",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        let mut wanted = gate.delta();
        if let Some(multiplier) = self.take_stuck() {
            wanted = wanted.multiply(multiplier);
        }
        let scene = SceneCollisions {
            world,
            binding: collision,
            subject: Some(self.powder_snow_subject(context)),
        };
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` it (a boat, a shulker) stop it too.
        let border = border.map(|b| (b, [self.position.x, self.position.z]));
        let mut collisions = horizon_client::collisions::EntityCollisions {
            blocks: scene,
            entities,
            border,
        };
        let moved = horizon_client::move_gate::entities_resolve_with_context(
            &mut gate,
            &mut collisions,
            self.bounds(),
            wanted,
            0.0,
            self.on_ground,
            self.collision_context(),
        )
        .unwrap_or(Vec3::ZERO);
        let from = self.position;
        let recorded = !gate.skipped() && horizon_client::entities::move_applies(wanted, moved);
        if recorded {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
        }
        if !gate.skipped()
            && (wanted.y != 0.0
                || context.side() == horizon_world::native_load_context::LoopSide::Server)
        {
            self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
            horizon_client::entities::check_body_support(
                &mut collisions.blocks,
                self.position,
                self.bounds(),
                self.on_ground,
                Some(moved),
                Some(self.collision_context()),
                &mut self.support,
            );
        }
        if moved.x != wanted.x {
            self.velocity.x = 0.0;
        }
        if moved.z != wanted.z {
            self.velocity.z = 0.0;
        }
        if moved.y != wanted.y {
            // Entity.restituteMovementAfterCollisions: slime bounces it.
            let p = horizon_client::entities::body_on_pos(
                world,
                facts,
                blocks,
                self.position,
                self.support.supporting_block,
                0.2,
            );
            let below = world.block(p.x, p.y, p.z);
            // Restitution reads the velocity, at rest after a stuck move.
            self.velocity.y = horizon_client::entities::vertical_collision_velocity(
                self.velocity.y,
                moved.y,
                0.04,
                wanted.y < 0.0,
                &*facts.get(below).name == "minecraft:slime_block",
            );
        }
        // Entity.move's last step: soul sand and honey slow the TNT's
        // horizontal speed. `blocks` is None only for the isolated unit tests.
        if let Some(blocks) = blocks {
            let factor = horizon_client::motion::block_speed_factor_at(
                world,
                blocks,
                context,
                self.position,
                self.support.supporting_block,
            );
            self.velocity = horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
        }
        let original = recorded.then_some(wanted);
        let tops =
            self.apply_effects_from_blocks(world, assets, facts, collision, from, original, blocks);
        // Entity.applyEffectsFromBlocks lets inside blocks clear the old fall,
        // then adds the difference between the recorded positions in double.
        let landed = if gate.skipped() {
            None
        } else {
            self.check_fall_damage(world, facts, from, original)
        };
        // Entity.scale(getAirDrag()): 0.98F, widened before it scales motion.
        self.velocity = horizon_client::entity_rules::scale_air_drag(self.velocity);
        if self.on_ground {
            self.velocity = Vec3::new(
                self.velocity.x * 0.7,
                self.velocity.y * -0.5,
                self.velocity.z * 0.7,
            );
        }
        self.fuse -= 1;
        if self.fuse > 0 {
            // PrimedTnt updates immersion after moving and decrementing its
            // fuse; water forgets the fall.
            // `Entity::push_by_fluid` for primed TNT (pushed by fluid, eye at
            // `eyeHeight(0.15F)`); that trait stays in horizon-client.
            let (bounds, at, eye) = (
                self.bounds(),
                self.position,
                self.position.y + f64::from(0.15_f32),
            );
            let (water, _, _) = horizon_client::entities::update_entity_fluids(
                bounds,
                at,
                eye,
                &mut self.velocity,
                world,
                fluids,
                context,
            );
            self.in_water = water > 0.0;
            if self.in_water {
                self.fall_distance = 0.0;
            }
        }
        Ok((tops, landed))
    }
}
impl horizon_client::join_seq::Joined for PrimedTnt {
    fn join_seq(&self) -> horizon_client::join_seq::JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, seq: horizon_client::join_seq::JoinSeq) {
        self.join = seq;
    }
    /// Primed TNT is found by box through its list's cell grid (`join_seq/grid.rs`).
    fn grid_point(&self) -> Option<[f64; 3]> {
        Some([self.position.x, self.position.y, self.position.z])
    }
}
horizon_mod_runtime::impl_attachment_lifetime!(PrimedTnt);
impl EntityRules for PrimedTnt {
    fn is_no_gravity(&self) -> bool {
        self.no_gravity
    }
    /// `PrimedTnt.getDefaultGravity`.
    fn get_default_gravity(&self) -> f64 {
        0.04
    }
}
