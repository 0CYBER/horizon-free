//! `ItemEntity`'s `Entity.move`: the tick's move step, its collision through
//! the move gate (arismoko/horizon#2414) and the block effects around it, in its own module so
//! `entities.rs` keeps its size.
use super::*;
impl ItemEntity {
    /// `ItemEntity.tick` up to the blocks' push. The game has just run the
    /// fluid push (`Entity::push_by_fluid`) and passes the heights it found;
    /// it pushes by a bubble column next (`Entity::push_by_bubble_column`) and
    /// then calls [`ItemEntity::tick_settle`]. `no_physics`: the item moves
    /// through blocks this tick ([`ItemEntity::inside_block`]).
    pub fn tick_move(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        no_physics: bool,
        heights: (f64, f64),
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> ItemStep {
        let step = self.tick_move_before_block_effects(
            world,
            facts,
            collision,
            no_physics,
            None,
            heights,
            entity_boxes,
            border,
            blocks,
            context,
        );
        self.finish_move_block_effects(world, facts, no_physics, blocks, step, context);
        step
    }

    /// `Entity.move`: resolve the item's move before the owner handles block
    /// contact and resumes block effects. `escape_speed`: with `no_physics`
    /// on a server, the speed of `Entity.moveTowardsClosestSpace`
    /// (`nextFloat() * 0.2 + 0.1`).
    pub fn tick_move_before_block_effects(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        collision: &BlockCollisionRegistry,
        no_physics: bool,
        escape_speed: Option<f32>,
        (water_height, lava_height): (f64, f64),
        entity_boxes: &[Aabb],
        border: Option<&BorderGeometry>,
        blocks: Option<&BoundMovementProperties>,
        context: &horizon_world::native_load_context::LoopContext,
    ) -> ItemStep {
        self.ticks += 1;
        self.previous = self.position;
        self.tick_pickup_delay();
        let mut prior_fall = self.fall_distance;
        let old_velocity = self.velocity;
        // Entity.updateInWaterStateAndDoFluidPushing: touching water resets the fall.
        if water_height > 0.0 {
            self.fall_distance = 0.0;
        }
        let in_water = water_height > f64::from(0.1f32);
        if in_water {
            // ItemEntity.setUnderwaterMovement: 0.99F, 5.0E-4F, 0.06F.
            self.set_fluid_movement(0.99_f32);
        } else if lava_height > f64::from(0.1f32) {
            // ItemEntity.setUnderLavaMovement: 0.95F, 5.0E-4F, 0.06F.
            self.set_fluid_movement(0.95_f32);
        } else {
            self.velocity = crate::entity_rules::velocity_with_gravity(
                context,
                self.id,
                "minecraft:item",
                self.position,
                self.velocity,
                self.get_gravity(),
            );
        }
        // ItemEntity.tick: out of a block placed on it after gravity, so the
        // escape's 0.75 scales the fallen vertical speed (#12018).
        if let Some(speed) = escape_speed {
            self.move_towards_closest_space(world, facts, speed);
        }
        let horizontal = self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z;
        // ItemEntity.tick: skip move 3 of 4 ticks while grounded with no
        // horizontal speed. The idle branch still runs bubble-column push
        // (`applyEffectsFromBlocksForLastMovements`), so lift builds up and
        // the item moves on the next wake-up (arismoko/horizon#4558).
        if !self.on_ground
            || horizontal > 1.0e-5
            || self.ticks.wrapping_add(self.id).is_multiple_of(4)
        {
            // `PowderSnowBlock.getCollisionShape`: a fall over 2.5 blocks lands on the falling
            // shape; an item never walks on powder snow.
            let scene = || SceneCollisions {
                world,
                binding: collision,
                subject: Some(
                    crate::collisions::PowderSnowSubject {
                        fall_distance: self.fall_distance,
                        ..Default::default()
                    }
                    .with_walkable(
                        context,
                        self.id,
                        crate::motion::powder_snow_walkable,
                    ),
                ),
            };
            let from = self.position;
            let wanted = self.velocity;
            // The item's Entity.move goes through the move gate (arismoko/horizon#2414): armed
            // before the move's own handling, no-physics and the stuck
            // multiplier included. PR 1a records the movement unchanged.
            let mut gate = crate::move_gate::armed(
                context,
                self.id,
                "minecraft:item",
                horizon_world::entity_move::MoverType::SelfMovement,
                wanted,
            );
            let record =
                |to, original| horizon_world::entity_move::MovementRecord { from, to, original };
            if gate.skipped() {
                self.last_move = Some(record(from, None));
                return ItemStep {
                    old_velocity,
                    prior_fall,
                    touched_water: false,
                    vertical_contact: None,
                    movement: None,
                    landed: None,
                    fall_move: None,
                };
            }
            let mut wanted = gate.delta();
            // Entity.move with noPhysics: straight through, the ground as it
            // was — and vanilla returns before the stuck multiplier, which
            // stays pending for the next move with physics.
            let moved = if no_physics {
                wanted
            } else {
                // Entity.move: a block the item sits in (cobweb, powder snow)
                // scales this move once and stops it.
                if self.stuck.length_squared() > 1.0e-7 {
                    wanted = wanted.multiply(self.stuck);
                    self.velocity = Vec3::ZERO;
                }
                self.stuck = Vec3::ZERO;
                // `Entity.collide`: the entities that `canBeCollidedWith` the item stop it
                // too (a boat, a shulker, a happy ghast held still; not a minecart), and
                // so does the world border (`Entity.collectAllColliders`).
                let mut collisions = crate::collisions::EntityCollisions {
                    blocks: scene(),
                    entities: entity_boxes,
                    border: border.map(|b| (b, [self.position.x, self.position.z])),
                };
                crate::move_gate::entities_resolve_with_context(
                    &mut gate,
                    &mut collisions,
                    self.bounds(),
                    wanted,
                    0.0,
                    self.on_ground,
                    self.collision_context(),
                )
                .unwrap_or(Vec3::ZERO)
            };
            let applied = move_applies(wanted, moved);
            if applied {
                self.position = Vec3::new(
                    self.position.x + moved.x,
                    self.position.y + moved.y,
                    self.position.z + moved.z,
                );
            }
            let original = (applied && !no_physics).then_some(wanted);
            self.last_move = Some(record(self.position, original));
            let mut landed = None;
            let mut vertical_contact = None;
            let mut touched_water = water_height > 0.0;
            if !no_physics {
                if wanted.y != 0.0
                    || context.side() == horizon_world::native_load_context::LoopSide::Server
                {
                    self.on_ground = wanted.y < 0.0 && moved.y != wanted.y;
                    check_body_support(
                        &mut scene(),
                        self.position,
                        self.bounds(),
                        self.on_ground,
                        Some(moved),
                        Some(self.collision_context()),
                        &mut self.support,
                    );
                }
                if moved.y != wanted.y {
                    vertical_contact = Some(self.vertical_contact(world, facts, blocks));
                }
                // The caller needs the landing before it resumes block effects.
                // makeStuckInBlock clears the old fall before this drop counts.
                if self.on_ground
                    && prior_fall != 0.0
                    && self.stuck_multiplier(world, facts).is_some()
                {
                    prior_fall = 0.0;
                    self.fall_distance = 0.0;
                }
                let dy = self.position.y - from.y;
                if !touched_water && (dy < 0.0 || self.fall_distance != 0.0) {
                    let dims = crate::pose::Dimensions::from_array(self.dims());
                    let movement = horizon_world::entity_move::MovementRecord {
                        from,
                        to: self.position,
                        original: applied.then_some(wanted),
                    };
                    touched_water = crate::block_contact::FallBreak::touches_water(
                        world,
                        facts,
                        movement,
                        |at| dims.bounds(at),
                    );
                }
                if touched_water {
                    self.fall_distance = 0.0;
                } else if dy < 0.0 {
                    self.fall_distance -= dy;
                }
                if self.on_ground {
                    if self.fall_distance > 0.0 {
                        landed = vertical_contact.map(|on| (on, self.fall_distance));
                    }
                    self.fall_distance = 0.0;
                }
            }
            // Entity.move: what the move was stopped on. They outlive the
            // tick, as vanilla's fields do, for the tracker that sends the
            // position at the type's update interval.
            self.vertical_collision = moved.y != wanted.y;
            // `Mth.equal` on x and z (1e-5 as a float), exact on y.
            let differs = |a: f64, b: f64| (b - a).abs() >= 9.999_999_747_378_752e-6;
            self.horizontal_collision = differs(moved.x, wanted.x) || differs(moved.z, wanted.z);
            if moved.x != wanted.x {
                self.velocity.x = 0.0;
            }
            if moved.z != wanted.z {
                self.velocity.z = 0.0;
            }
            if let Some(pos) = vertical_contact {
                // Entity.getBlockBounciness: the restitution of the block landed on (slime's,
                // a bed's), none where the block suppresses bounces.
                let restitution = if self.on_ground {
                    let block =
                        blocks.and_then(|blocks| blocks.get(world.block(pos.x, pos.y, pos.z)).ok());
                    if block.is_some_and(|block| block.suppresses_bounce) {
                        0.0
                    } else if slime_at(world, facts, pos) {
                        1.0
                    } else {
                        block.map_or(0.0, |block| block.coefficients.bounce_restitution)
                    }
                } else {
                    0.0
                };
                self.velocity.y = vertical_bounce_velocity(
                    wanted.y,
                    moved.y,
                    ITEM_GRAVITY,
                    self.on_ground,
                    restitution,
                );
            }
            return ItemStep {
                old_velocity,
                vertical_contact,
                movement: Some(wanted),
                landed,
                prior_fall,
                touched_water,
                fall_move: (!no_physics).then_some((from, moved, applied)),
            };
        }
        // applyEffectsFromBlocksForLastMovements still checks the ground,
        // including on a newly loaded item's first idle tick.
        let mut landed = None;
        if !no_physics {
            self.slime_step_on(world, facts, blocks);
            if self.fall_distance > 0.0 {
                landed = Some((
                    self.vertical_contact(world, facts, blocks),
                    self.fall_distance,
                ));
            }
            self.fall_distance = 0.0;
        }
        ItemStep {
            old_velocity,
            landed,
            vertical_contact: None,
            movement: None,
            prior_fall,
            touched_water: false,
            fall_move: None,
        }
    }

    /// `Entity.getOnPosLegacy` for the landing and its collision response.
    fn vertical_contact(
        &self,
        world: &World,
        facts: &BlockFacts,
        blocks: Option<&BoundMovementProperties>,
    ) -> BlockPos {
        body_on_pos(
            world,
            facts,
            blocks,
            self.position,
            self.support.supporting_block,
            0.2,
        )
    }

    /// Resume the normal block effects after the collision response.
    pub fn finish_move_block_effects(
        &mut self,
        world: &World,
        facts: &BlockFacts,
        no_physics: bool,
        blocks: Option<&BoundMovementProperties>,
        step: ItemStep,
        context: &horizon_world::native_load_context::LoopContext,
    ) {
        if step.movement.is_some() {
            // Entity.move applies the block's speed factor before block effects.
            if !no_physics && let Some(blocks) = blocks {
                let factor = crate::motion::block_speed_factor_at(
                    world,
                    blocks,
                    context,
                    self.position,
                    self.support.supporting_block,
                );
                self.velocity =
                    horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
            }
            self.apply_honey_slide(world, facts);
            // Entity.move already consumed the previous multiplier. A later
            // makeStuckInBlock overrides stepOn, but empty air must not clear it.
            if let Some(stuck) = self.stuck_multiplier(world, facts) {
                // Keep the drop recorded after makeStuckInBlock. A landing
                // or water still zeroes the whole fall.
                self.fall_distance = if self.on_ground || step.touched_water {
                    0.0
                } else {
                    (-step.fall_dy()).max(0.0)
                };
                self.stuck = stuck;
            } else if no_physics {
                // A move out of an obstruction ran no step parts.
                self.stuck = Vec3::ZERO;
            }
        }
    }
}
