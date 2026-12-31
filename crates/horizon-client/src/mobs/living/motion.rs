//! Entity movement (`do_move`, `move_relative`, restitution, block effects, support tracking,
//! and movement emission / footsteps).
use super::*;

impl Mob {
    /// Entity.moveRelative: input rotated by yaw and scaled to `speed`,
    /// added through `addDeltaMovement`: a nonfinite input vector, or a
    /// nonfinite sum, leaves the motion standing.
    pub fn move_relative(&mut self, speed: f32, input: Vec3) {
        let len_sq = input.x * input.x + input.y * input.y + input.z * input.z;
        if len_sq < 1.0e-7 {
            // `getInputVector` is `Vec3.ZERO`, still added to the motion: a -0.0 becomes 0.0.
            let sum = Vec3::new(
                self.velocity.x + 0.0,
                self.velocity.y + 0.0,
                self.velocity.z + 0.0,
            );
            if sum.is_finite() {
                self.velocity = sum;
            }
            return;
        }
        let v = if len_sq > 1.0 {
            // Vec3.normalize
            let l = len_sq.sqrt();
            if l < f64::from(1.0e-5_f32) {
                Vec3::ZERO
            } else {
                Vec3::new(input.x / l, input.y / l, input.z / l)
            }
        } else {
            input
        };
        let v = Vec3::new(
            v.x * f64::from(speed),
            v.y * f64::from(speed),
            v.z * f64::from(speed),
        );
        let angle = f64::from(self.yaw * trig::DEG_TO_RAD);
        let (s, c) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
        // 26.4 `Entity.addDeltaMovement` drops a non-finite delta entirely.
        let rotated = Vec3::new(v.x * c - v.z * s, v.y, v.z * c + v.x * s);
        if rotated.is_finite() {
            self.velocity = Vec3::new(
                self.velocity.x + rotated.x,
                self.velocity.y + rotated.y,
                self.velocity.z + rotated.z,
            );
        }
    }
    /// Entity.move with block collisions and step-up; updates collision flags
    /// and fall distance (Entity.checkFallDamage).
    /// `EntityGetter.getEntityCollisions(this, box.expandTowards(movement))`:
    /// the boxes of the mobs whose `canBeCollidedWith(this)` holds (a living
    /// shulker, a happy ghast held still), but not this mob's vehicle or a
    /// fellow passenger (`Entity.canCollideWith`).
    fn entity_collisions(&self, w: &MobWorld, movement: Vec3) -> Vec<Aabb> {
        let area = self.bounds().expand_towards(movement);
        if area.average_size() < 1.0e-7 {
            return Vec::new();
        }
        let area = area.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        let mover = self.species();
        let blocks = |s: &&super::super::Seen| {
            s.id != self.id
                && s.blocks_mob(mover)
                && s.bounds.intersects(area)
                && !self.passenger_of_same_vehicle(s.id, s.vehicle)
        };
        let mut boxes: Vec<Aabb> = match w.others_solid {
            Some(slots) => slots
                .iter()
                .map(|&i| &w.others[i as usize])
                .filter(blocks)
                .map(|s| s.bounds)
                .collect(),
            None => w.others.iter().filter(blocks).map(|s| s.bounds).collect(),
        };
        for &(id, vehicle, bounds) in w.solid_entities {
            if id != self.id
                && bounds.intersects(area)
                && !self.passenger_of_same_vehicle(id, vehicle)
            {
                boxes.push(bounds);
            }
        }
        boxes
    }
    /// `Entity.isPassengerOfSameVehicle` toward the entity `id` riding
    /// `vehicle`: one rides the other, or both ride the same one.
    fn passenger_of_same_vehicle(&self, id: u32, vehicle: Option<u32>) -> bool {
        self.extra.mount == Some(id)
            || vehicle == Some(self.id)
            || (self.extra.mount.is_some() && vehicle == self.extra.mount)
    }
    pub fn do_move(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
        gate: &mut MoveGate,
    ) {
        crate::move_gate::arm(
            gate,
            w.loop_context,
            self.id,
            &self.kind.id,
            MoverType::SelfMovement,
            self.velocity,
        );
        if gate.skipped() {
            return;
        }
        let mut wanted = gate.delta();
        // Entity.move: with noPhysics the delta is applied through every block,
        // and no collision flag is set.
        if self.no_physics {
            self.position = self.position.add_vector(wanted);
            self.horizontal_collision = false;
            self.vertical_collision = false;
            self.vertical_collision_below = false;
            return;
        }
        // Entity.move: a block the mob is stuck in (sweet berry bush) scales
        // this move once and stops it.
        if self.stuck_multiplier.length_squared() > 1.0e-7 {
            wanted = wanted.multiply(self.stuck_multiplier);
            self.stuck_multiplier = Vec3::ZERO;
            self.velocity = Vec3::ZERO;
        }
        let step = self.max_up_step(w.attributes);
        let from = self.position;
        let scene = SceneCollisions {
            world: w.world,
            binding: w.collision,
            subject: Some(self.collision_subject().with_walkable(
                w.loop_context,
                self.id,
                crate::motion::powder_snow_walkable,
            )),
        };
        // Entity.collide: the world border's walls stop the mob too, and so
        // do the entities it may not pass through.
        let border = w.border.map(|b| (b, [self.position.x, self.position.z]));
        let entities = self.entity_collisions(w, wanted);
        let moved = crate::move_gate::scene_resolve_in_border_with(
            gate,
            scene,
            self.bounds(),
            wanted,
            step,
            self.on_ground,
            border,
            &entities,
        )
        .unwrap_or(Vec3::ZERO);
        let length = moved.x * moved.x + moved.y * moved.y + moved.z * moved.z;
        let wanted_length = wanted.x * wanted.x + wanted.y * wanted.y + wanted.z * wanted.z;
        // Since 26.4 `Entity.move` records an `Entity.Movement(from, to)` for
        // the applied position change, and `applyEffectsFromBlocks` feeds the
        // fall update the summed `to.y - from.y` of those records — the
        // position difference, not the collide delta (they differ by rounding
        // at the position's magnitude).
        let mut fall_dy = 0.0;
        if length > 1.0e-7 || wanted_length - length < 1.0e-7 {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
            fall_dy = self.position.y - from.y;
            super::super::living::section_writes::record_with(
                self.id,
                self.join,
                from,
                self.position,
                w.section_writer.clone(),
            );
        }
        // !Mth.equal(delta, movement)
        let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
        let x_hit = differs(wanted.x, moved.x);
        let z_hit = differs(wanted.z, moved.z);
        self.horizontal_collision = x_hit || z_hit;
        // A server's mobs are authoritative (`isLocalInstanceAuthoritative`):
        // the vertical flags update even without vertical movement.
        let vertical = wanted.y != moved.y;
        self.vertical_collision = vertical;
        self.vertical_collision_below = vertical && wanted.y < 0.0;
        self.on_ground = self.vertical_collision_below;
        // Entity.setOnGroundWithMovement's checkSupportingBlock, before
        // checkFallDamage reads the landing block (getOnPosLegacy).
        self.check_supporting_block(w, Some(moved));
        // `Entity.updateFallDistanceAndCheckFallDamage` then the species'
        // `checkFallDamage`: Strider's lava breaks the fall, and Bat and
        // Bee's do nothing (the accumulation still happened). The fall sees
        // this move's recorded position difference (`fall_dy` above), as
        // `applyEffectsFromBlocks` sums the tick's `Movement` records.
        let fall_moved = Vec3::new(moved.x, fall_dy, moved.z);
        if self.fall_distance > 0.0 || fall_dy < 0.0 {
            self.break_fall(
                w,
                MovementRecord {
                    from,
                    to: self.position,
                    original: Some(wanted),
                },
            );
        }
        self.check_fall_damage(w, level, fall_moved, events);
        self.restitute_movement(w, level, wanted, moved);
        self.movement_emission(w, moved, events);
        // Entity.move's last step: soul sand, honey and the like slow the
        // horizontal speed of whatever the mob stands in or on.
        let factor = self.block_speed_factor(w);
        self.velocity = horizon_world::entity_move::scale_by_block_speed(self.velocity, factor);
    }
    /// `Entity.restituteMovementAfterCollisions`, shared by travel and piston pushes.
    pub fn restitute_movement(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        wanted: Vec3,
        moved: Vec3,
    ) {
        let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
        let x_hit = differs(wanted.x, moved.x);
        let z_hit = differs(wanted.z, moved.z);
        let vertical = wanted.y != moved.y;
        // Entity.restituteMovementAfterCollisions: the colliding components
        // bounce back by the entity's bounciness or the block's (a slime
        // block, a bed), whichever is larger. A mob never sneaks, so nothing
        // suppresses its bounce there.
        if wanted.y.abs() > 0.0 && vertical || x_hit || z_hit {
            let collision_below = vertical && wanted.y < 0.0;
            // The block under the mob is only read by the restitution when a
            // bounce can come from it: with no bounciness of its own, a mob
            // whose fall speed this move does not exceed its gravity (the
            // grounded standstill: gravity is reapplied after the move)
            // bounces by zero come what may, and no bounce event fires. Then
            // the block is never asked, so it is not read here either.
            let below_faster_than_gravity = collision_below
                && matches!(
                    (-self.velocity.y).partial_cmp(&self.effective_gravity_in(w)),
                    Some(std::cmp::Ordering::Greater) | None
                );
            let needs_block = self.entity_bounciness() != 0.0 || below_faster_than_gravity;
            // Entity.getOnPos(0.2F): the block whose bounce this move sees, the supporting
            // block's column where one holds the mob (a fence or wall's own position).
            let (block, on) = if needs_block {
                let [x, y, z] = self.block_on_legacy(w);
                (w.world.block(x, y, z), BlockPos::new(x, y, z))
            } else {
                (BlockStateId(0), BlockPos::new(0, 0, 0))
            };
            let input = RestitutionInput {
                block,
                collided_x: x_hit,
                collided_z: z_hit,
                vertical_collision: vertical,
                collision_below,
                living: true,
                resolved_movement: moved,
                fall_distance: self.fall_distance,
            };
            // The port's phases cannot fail for a mob: a block outside the
            // registry reads as one with no bounce, never as an error.
            let _ = restitute_movement(
                &mut MobRestitution {
                    mob: self,
                    world: w,
                    level,
                    on,
                },
                input,
            );
        }
    }
    /// `LivingEntity.getBlockSpeedFactor`: `Entity.getBlockSpeedFactor` at the mob's
    /// feet, lerped toward 1 by its `movement_efficiency` (Soul Speed's modifier).
    pub(crate) fn block_speed_factor(&self, w: &MobWorld) -> f32 {
        let factor = crate::motion::block_speed_factor_at(
            w.world,
            w.movement,
            w.loop_context,
            self.position,
            self.supporting.map(|[x, y, z]| BlockPos::new(x, y, z)),
        );
        let efficiency = self
            .extra
            .location_effects
            .as_ref()
            .map_or(0.0, |l| l.efficiency.clamp(0.0, 1.0) as f32);
        // Mth.lerp(efficiency, factor, 1.0F)
        factor + efficiency * (1.0 - factor)
    }
    /// `Entity.getBlockPosBelowThatAffectsMyMovement`: `getOnPos(0.500001F)`, the block a
    /// `movement_affected_by` predicate reads (Soul Speed's soul sand).
    pub fn movement_affecting_pos(&self, w: &MobWorld) -> [i32; 3] {
        self.supported_on_pos(
            w,
            self.supporting,
            horizon_world::movement_support::MOVEMENT_SUPPORT_OFFSET,
        )
    }
    /// `Entity.applyEffectsFromBlocks` as `LivingEntity.aiStep` runs it, after
    /// `travel` has moved the mob and applied the drag of its fluid (not inside
    /// `Entity.move`): bubble columns push the mob, so the push is not slowed
    /// by that tick's drag, and the server shows the surface of one it is at the
    /// top of.
    pub fn apply_effects_from_blocks(&mut self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        self.apply_bubbles_on_path(w, events, self.previous, self.position);
    }
    /// A step can teleport the mob. Its inside effects still use the recorded move.
    pub(in crate::mobs) fn apply_bubbles_on_path(
        &mut self,
        w: &MobWorld,
        events: &mut Vec<MobEvent>,
        from: Vec3,
        to: Vec3,
    ) {
        let client_moves = self.extra.client_moves.take();
        // Entity.isAffectedByBlocks: a mob with noPhysics (a mod's setter) takes none.
        if self.no_physics {
            return;
        }
        // handleMoveVehicle has already counted the packet's drop. A mount
        // steered by a client still walks its blocks here, without adding the
        // drop again. A final absSnapTo can extend the recorded path.
        if let Some(moves) = client_moves {
            for movement in moves.ending_at(self.position) {
                self.break_fall(w, movement);
            }
        }
        let mut tops = Vec::new();
        // Entity.applyEffectsFromBlocks walks the recorded move, so a mob
        // leaving a column sideways this tick still gets its last lift. The
        // final box alone misses columns the start of the move touched.
        let swept = self.bounds_at(from).union_bounds(self.bounds_at(to));
        if crate::motion::bubble_column_push_over(
            w.world,
            w.registry,
            w.facts,
            w.collision,
            swept,
            &mut self.velocity,
            |pos| tops.push(pos),
        ) {
            self.fall_distance = 0.0;
        }
        for pos in tops {
            events.push(MobEvent::BubbleColumnParticles {
                pos: [pos.x, pos.y, pos.z],
            });
        }
    }
    /// Entity.applyMovementEmissionAndPlaySound: walked distance, footsteps
    /// and swimming sounds.
    pub(in crate::mobs) fn movement_emission(
        &mut self,
        w: &MobWorld,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        if !super::super::ai::emits_movement(self) || self.extra.mount.is_some() {
            return;
        }
        // A move that resolved to nothing adds no walking distance, and with
        // no step due it reaches none of the sounds below: the block under
        // the mob is not read for it. Bees flap and chickens and parrots
        // flap at a standstill in the air, so they keep the full walk; on
        // the ground (a supporting block found by this move, never air) the
        // flap branches below are not reached either.
        if moved.x == 0.0
            && moved.y == 0.0
            && moved.z == 0.0
            && (!matches!(
                self.species(),
                super::super::Species::Bee
                    | super::super::Species::Chicken
                    | super::super::Species::Parrot
            ) || (self.on_ground && self.supporting.is_some()))
        {
            self.ai.steps.move_dist += 0.0;
            self.ai.steps.fly_dist += 0.0;
            if self.ai.steps.move_dist <= self.ai.steps.next_step {
                return;
            }
        }
        let full = (moved.length() * f64::from(0.6_f32)) as f32;
        let horizontal =
            ((moved.x * moved.x + moved.z * moved.z).sqrt() * f64::from(0.6_f32)) as f32;
        let supporting = self.supporting;
        let on = self.supported_on_pos(w, supporting, 1.0e-5);
        let state = w.world.block(on[0], on[1], on[2]);
        let climbable = w
            .climbing
            .get(state)
            .is_some_and(horizon_world::climbing::ClimbingState::is_climbable)
            || w.movement.get(state).is_ok_and(|b| b.powder_snow);
        let steps = &mut self.ai.steps;
        steps.move_dist += if climbable { full } else { horizontal };
        steps.fly_dist += full;
        if steps.move_dist > steps.next_step && !w.facts.is_air(state) {
            let legacy = self.supported_on_pos(w, supporting, 0.2);
            let legacy_state = w.world.block(legacy[0], legacy[1], legacy[2]);
            let produced = !w.facts.is_air(legacy_state)
                && (self.on_ground || climbable)
                && !self.fluids_swimming();
            if produced {
                // `getMovementEmission().emitsSounds()`: the footfall is played
                // only for a type whose emission is `ALL`, while the step game
                // event below is sent by `EVENTS` types too.
                let heard = super::super::ai::movement_sounds(self);
                if super::super::equine::hoof_steps(self.species()) {
                    if heard && !self.silent {
                        super::super::equine::play_step(self, w, legacy, legacy_state, events);
                    }
                } else if let Some((sound, volume, pitch)) =
                    super::super::entity_sounds::step(self, w, legacy, legacy_state)
                    && heard
                    && !self.silent
                {
                    // Entity.playStepSound goes through playSound: the block's
                    // step sound on the mob's source, not Blocks.
                    events.push(self.played_sound_id(sound, volume, pitch));
                }
                // Entity.walkingStepSound: the amethyst chime after the
                // footfall, by the effect block's state.
                if heard {
                    self.amethyst_step_chime(w, legacy_state, events);
                }
                // Entity.vibrationAndSoundEffectsFromBlock: the step's game
                // event, with the supporting block's state when the effect
                // block is another.
                events.push(MobEvent::GameEvent {
                    event: "minecraft:step",
                    at: [self.position.x, self.position.y, self.position.z],
                    source: self.id,
                    state: if legacy == on { legacy_state } else { state },
                });
                self.ai.steps.next_step = self.next_step();
            } else if self.fluids.in_water {
                self.ai.steps.next_step = self.next_step();
                // Entity.waterSwimSound, and SkeletonHorse.playSwimSound's
                // mapping of the volume it works out.
                let v = self.velocity;
                let speed =
                    (v.x * v.x * f64::from(0.2_f32) + v.y * v.y + v.z * v.z * f64::from(0.2_f32))
                        .sqrt() as f32;
                let volume = super::super::equine::swim_volume(self, 1.0_f32.min(speed * 0.35));
                if !super::super::ai::movement_sounds(self) {
                    return;
                }
                let pitch = 1.0 + (self.random.next_float() - self.random.next_float()) * 0.4;
                // Entity.playSwimSound asks getSwimSound for its sound even
                // when the mob is silent, and a skeleton horse counts there.
                let sound = super::super::ai::swim_sound(self);
                if !self.silent {
                    events.push(self.played_sound(sound, volume, pitch));
                }
            }
        } else if w.facts.is_air(state)
            && self.species() == super::super::Species::Bee
            && !self.on_ground
            && self.age.is_multiple_of(2)
        {
            // Entity.processFlappingMovement: a flying bee beats its wings on
            // every other tick (Bee.isFlapping, TICKS_PER_FLAP is 2).
            events.push(MobEvent::GameEvent {
                event: "minecraft:flap",
                at: [self.position.x, self.position.y, self.position.z],
                source: self.id,
                state: horizon_world::registry::BlockStateId(0),
            });
        } else if w.facts.is_air(state) {
            // Entity.processFlappingMovement: onFlap runs before the game
            // event. Silent birds still emit it, independently of sound.
            let flapped = match self.species() {
                super::super::Species::Chicken => {
                    super::super::farm::chicken_process_flapping(self)
                }
                super::super::Species::Parrot => {
                    super::super::parrot::process_flapping(self, events)
                }
                _ => false,
            };
            if flapped {
                events.push(MobEvent::GameEvent {
                    event: "minecraft:flap",
                    at: [self.position.x, self.position.y, self.position.z],
                    source: self.id,
                    state: horizon_world::registry::BlockStateId(0),
                });
            }
        }
    }
    /// `Entity.playAmethystStepSound`: a step on
    /// `#minecraft:crystal_sound_blocks` rings the chime at most once every 20
    /// ticks, swelling by 0.07 a step and pitched by the mob's own random. A
    /// silent mob rings nothing but still swells and draws.
    pub(super) fn amethyst_step_chime(
        &mut self,
        w: &MobWorld,
        state: BlockStateId,
        events: &mut Vec<MobEvent>,
    ) {
        let tick = self.age as i32;
        let last = self.ai.steps.last_crystal_sound_play_tick;
        if tick < last + 20
            || !w.has_tag("minecraft:crystal_sound_blocks", &w.facts.get(state).name)
        {
            return;
        }
        let decayed = self.ai.steps.crystal_sound_intensity
            * horizon_core::jmath::pow(0.997, f64::from(tick - last)) as f32;
        let intensity = 1.0_f32.min(decayed + 0.07);
        self.ai.steps.crystal_sound_intensity = intensity;
        let pitch = 0.5 + intensity * self.random.next_float() * 1.2;
        let volume = 0.1 + intensity * 1.2;
        if !self.silent {
            let at = [self.position.x, self.position.y, self.position.z];
            events.push(MobEvent::SourcedSound(
                "block.amethyst_block.chime",
                self.sound_source(),
                at,
                volume,
                pitch,
            ));
        }
        self.ai.steps.last_crystal_sound_play_tick = tick;
    }
    /// `Entity.nextStep`: the next whole metre walked; a warden's steps come
    /// every 0.55, a strider's every 0.6, a turtle's every 0.15.
    pub(super) fn next_step(&self) -> f32 {
        let walked = self.ai.steps.move_dist;
        if self.kind.species == super::super::Species::Warden {
            walked + 0.55
        } else if self.kind.species == super::super::Species::Strider {
            walked + 0.6
        } else if self.kind.species == super::super::Species::Turtle {
            walked + 0.15
        } else {
            (walked as i32).wrapping_add(1) as f32
        }
    }
    /// Entity.isSwimming (mobs never swim in the player sense).
    pub(super) fn fluids_swimming(&self) -> bool {
        false
    }
    /// `Entity.checkSupportingBlock`'s foot test area and reference point
    /// (`mainSupportingBlockPos`'s search), while on the ground.
    pub fn supporting_query(&self) -> Option<(Aabb, Vec3)> {
        if !self.on_ground {
            return None;
        }
        let b = self.bounds();
        use horizon_core::geometry::Axis;
        let area = Aabb::new(
            Vec3::new(b.min(Axis::X), b.min(Axis::Y) - 1.0e-6, b.min(Axis::Z)),
            Vec3::new(b.max(Axis::X), b.min(Axis::Y), b.max(Axis::Z)),
        );
        Some((area, self.position))
    }
    /// `Entity.checkSupportingBlock`: on the ground, the block under the
    /// feet (`mainSupportingBlockPos`) becomes the found one when one is
    /// found or `onGroundNoBlocks` was already set, else it is looked for
    /// again where the mob came from (the movement retry, skipped for
    /// `setOnGround`'s null argument, which keeps the old block on a miss).
    /// Off the ground both fields clear.
    pub(super) fn check_supporting_block(&mut self, w: &MobWorld, movement: Option<Vec3>) {
        let Some((area, from)) = self.supporting_query() else {
            self.on_ground_no_blocks = false;
            self.supporting = None;
            return;
        };
        let mut found = w.supporting_block(area, from);
        if found.is_some() || self.on_ground_no_blocks {
            self.supporting = found;
        } else if let Some(movement) = movement {
            let back = Vec3::new(-movement.x, 0.0, -movement.z);
            found = w.supporting_block(area.move_by(back), from);
            self.supporting = found;
        }
        self.on_ground_no_blocks = found.is_none();
    }
    /// `Entity.getBlockStateOnLegacy`'s position: 0.2 below the feet, or the
    /// supporting block.
    pub(in crate::mobs) fn block_on_legacy(&self, w: &MobWorld) -> [i32; 3] {
        self.supported_on_pos(w, self.supporting, 0.2)
    }
    /// `Entity.getOnPos(offset)` with a supporting block: its column, or the
    /// supporting block itself for a wall or a fence gate at any offset and
    /// for a fence up to half a block down.
    pub(super) fn supported_on_pos(
        &self,
        w: &MobWorld,
        supporting: Option<[i32; 3]>,
        offset: f32,
    ) -> [i32; 3] {
        let Some(p) = supporting else {
            return self.on_pos(offset);
        };
        if offset <= 1.0e-5 {
            return p;
        }
        let state = w.world.block(p[0], p[1], p[2]);
        // (!(offset <= 0.5) || !FENCES) && !WALLS && !(FenceGateBlock)
        let keeps_column = w.movement.get(state).is_ok_and(|b| {
            b.wall || b.coefficients.fence_gate || (f64::from(offset) <= 0.5 && b.fence)
        });
        if keeps_column {
            p
        } else {
            [
                p[0],
                (self.position.y - f64::from(offset)).floor_i32(),
                p[2],
            ]
        }
    }
    /// Entity.getOnPos(offset) without a supporting block record.
    pub fn on_pos(&self, offset: f32) -> [i32; 3] {
        [
            self.position.x.floor_i32(),
            (self.position.y - f64::from(offset)).floor_i32(),
            self.position.z.floor_i32(),
        ]
    }
}

/// `Entity.restituteMovementAfterCollisions`' native inputs, bound for a mob:
/// its own bounciness attribute, the block's coefficients and the pose of a
/// mob that never sneaks. The phases themselves are
/// `movement_restitution::restitute_movement`, the same port the player and
/// dropped items use.
struct MobRestitution<'a, 'w, 'l> {
    mob: &'a mut Mob,
    world: &'a MobWorld<'w>,
    level: &'a mut DamageLevel<'l>,
    /// `Entity.getOnPosLegacy`: the block whose bounce this move sees.
    on: BlockPos,
}
impl<'a, 'w, 'l> MobRestitution<'a, 'w, 'l> {
    /// The block's movement data: its coefficients and its bounce tag.
    fn movement(
        &self,
        state: BlockStateId,
    ) -> Result<horizon_world::movement_properties::MovementBlock, ()> {
        self.world.movement.get(state).map_err(|_| ())
    }
}
impl RestitutionWorld for MobRestitution<'_, '_, '_> {
    // The block data cannot fail here: a state the registry does not know
    // reads as a block with no bounce, never as an error.
    type Error = ();
    /// The entity's own suppression is its sneak pose, and a mob never
    /// sneaks; the block's tag is `block_suppresses_bounce` below.
    fn suppressing_bounce(&mut self) -> Result<bool, ()> {
        Ok(false)
    }
    /// `getAttributeValue(BOUNCINESS)`: a sulfur cube's.
    fn entity_bounciness(&mut self) -> Result<f64, ()> {
        Ok(self.mob.entity_bounciness())
    }
    fn velocity(&mut self) -> Result<Vec3, ()> {
        Ok(self.mob.velocity)
    }
    /// `living_motion::effective_gravity`: the gravity attribute, floored to
    /// 0.01 while a Slow Falling mob is on its way down.
    fn effective_gravity(&mut self) -> Result<f64, ()> {
        Ok(self.mob.effective_gravity_in(self.world))
    }
    fn block_suppresses_bounce(&mut self, state: BlockStateId) -> Result<bool, ()> {
        Ok(self.movement(state)?.suppresses_bounce)
    }
    /// `Entity.getBlockBounciness`: the restitution of the block under the
    /// entity, so a mob landing on a slime block or a bed bounces too, after
    /// the block's parts, on the side that ticks the mob.
    fn block_bounce_restitution(&mut self, state: BlockStateId) -> Result<f32, ()> {
        let own = self.movement(state)?.coefficients.bounce_restitution;
        let client_side = self.world.loop_context.side() == LoopSide::Client;
        let contact = crate::block_contact::Contact {
            entity: self.mob.id as i32,
            kind: &self.mob.kind.id,
            state,
            position: self.on,
        };
        Ok(crate::block_contact::bounce_restitution(
            &mut self.level.reborrow().on_client(client_side),
            contact,
            own,
        ))
    }
    /// `LivingEntity.getAirDrag`.
    fn air_drag(&mut self) -> Result<f32, ()> {
        Ok(self.mob.air_drag())
    }
    /// `Entity.getBlockPosBelowThatAffectsMyMovement`: `Entity.getOnPos(0.500001F)`,
    /// which keeps the supporting fence gate's or wall's column. The offset is
    /// over 0.5, so the fence case never applies.
    fn movement_support_position(&mut self) -> Result<BlockPos, ()> {
        let position = self.mob.position;
        let offset = f64::from(horizon_world::movement_support::MOVEMENT_SUPPORT_OFFSET);
        let Some(support) = self.mob.supporting else {
            return Ok(BlockPos::new(
                position.x.floor_i32(),
                (position.y - offset).floor_i32(),
                position.z.floor_i32(),
            ));
        };
        let state = self.world.world.block(support[0], support[1], support[2]);
        let keeps_column = self
            .movement(state)
            .is_ok_and(|b| b.wall || b.coefficients.fence_gate);
        Ok(if keeps_column {
            BlockPos::new(support[0], support[1], support[2])
        } else {
            BlockPos::new(support[0], (position.y - offset).floor_i32(), support[2])
        })
    }
    /// `BlockLandingRegistry.bounce_on`'s only case is the shelf mushroom's
    /// bounce sound, which no path plays yet (`landing.rs` binds it for the
    /// player too and the game's sound code resolves neither).
    fn bounce_on(
        &mut self,
        state: BlockStateId,
        position: BlockPos,
        fall_distance: f64,
        movement: Vec3,
    ) -> Result<Vec3, ()> {
        Ok(crate::block_contact::bounce(
            self.level,
            crate::block_contact::Contact {
                entity: self.mob.id as i32,
                kind: &self.mob.kind.id,
                state,
                position,
            },
            fall_distance,
            movement,
        ))
    }
    fn bounce_event(&mut self) -> Result<(), ()> {
        Ok(())
    }
    /// `Entity.syncPosition`: the tracker keeps where the mob bounced as a
    /// step of its next move (`SteppedInterpolationTracker.updateTracking`).
    fn mark_position_for_sync(&mut self) {
        self.mob.sync_position = true;
    }
    fn set_velocity(&mut self, velocity: Vec3) -> Result<(), ()> {
        self.mob.velocity = velocity;
        Ok(())
    }
}
