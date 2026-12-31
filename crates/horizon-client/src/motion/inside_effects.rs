use super::*;

impl MotionWorld<'_, '_, '_> {
    /// `Entity.applyEffectsFromBlocks` for the blocks Horizon's player reacts
    /// to inside its movement path: powder snow (`PowderSnowBlock.entityInside`
    /// and the FREEZE / EXTINGUISH effects), cobwebs, sweet berry bushes,
    /// cactus and lit campfires, and the magma and slime blocks it stands on
    /// (`stepOn`). Pressure plates, tripwires and rails are the world tick's
    /// scan.
    pub fn apply_effects_from_blocks(&mut self) -> Result<()> {
        // A server replay predicts the client's movement. Its step and the
        // inside walk that follows must never produce a second server contact.
        if self.player.replaying
            && let Some(level) = crate::block_contact::current_level()
        {
            return crate::block_contact::in_client_level(level, || {
                self.effects_from_blocks(BlockPass::Client)
            });
        }
        self.effects_from_blocks(BlockPass::Client)
    }
    /// The part of `applyEffectsFromBlocks` a server's player must see before
    /// its landing is checked: `ServerGamePacketListenerImpl.handleMovePlayer`
    /// runs `move` and then `doCheckFallDamage`, and `checkInsideBlocks` lets a
    /// cobweb, a sweet berry bush or powder snow (while the block at its feet
    /// is powder snow) call `makeStuckInBlock`, forgetting the fall, before
    /// that check reads it. Only the fall and the impulse are applied; the
    /// slowing is the client's, and `server_block_damage` does the rest. The
    /// moves stay in the history for it.
    pub fn server_stuck_in_blocks(&mut self, from: Vec3) -> Result<()> {
        self.player.old_position = from;
        self.effects_from_blocks(BlockPass::ServerStuck)
    }
    /// `ServerPlayer.fallDamageResettingHack` for a downward move its client sent, before that
    /// move's fall check: portals and `#fall_damage_resetting` blocks its centre passes through
    /// forget the fall, water its box touches zeroes it with the move's own drop. True if the
    /// fall was forgotten. `portal_is_instant`: `players_nether_portal_default_delay` is 0.
    pub fn server_fall_resets(
        &mut self,
        from: Vec3,
        to: Vec3,
        portal_is_instant: bool,
    ) -> Result<bool> {
        let mut resets = fall_resets::ServerFallResets {
            m: self,
            portal_is_instant,
        };
        use horizon_world::world_ray::{FallHackError, fall_reset_hack};
        let count =
            fall_reset_hack(&mut resets, to, from, 1_000_000).map_err(|error| match error {
                FallHackError::Traversal(error) => error.into(),
                FallHackError::World(error) => error,
            })?;
        Ok(count > 0)
    }
    /// What `applyEffectsFromBlocks` does to a server's player along the
    /// moves its client sent since `from` (in its history): the damage of
    /// magma, cactus, lit campfires and grown sweet berry bushes, and powder
    /// snow's FREEZE, then `LivingEntity.aiStep`'s freezing and its damage.
    /// Its client moves it, using the movement speed this server sends.
    pub fn server_block_damage(&mut self, from: Vec3) -> Result<()> {
        self.server_block_contacts(from)?;
        self.server_freezing()
    }

    /// The block pass alone for a server player whose `LivingEntity.tickEffects`
    /// and travel still have to run before `LivingEntity.aiStep` checks freezing.
    pub fn server_block_contacts(&mut self, from: Vec3) -> Result<()> {
        self.player.old_position = from;
        // Entity.baseTick
        self.player.was_in_powder_snow = self.player.in_powder_snow;
        self.player.in_powder_snow = false;
        self.effects_from_blocks(BlockPass::ServerDamage)
    }

    /// `LivingEntity.aiStep`'s ServerLevel-only freezing step, after block
    /// contact. Both the frozen count and the speed modifier are synced.
    pub fn server_freezing(&mut self) -> Result<()> {
        if !self.player.can_freeze()
            || (!self.player.in_powder_snow && !self.player.status.freezing)
        {
            self.player.ticks_frozen = (self.player.ticks_frozen - 2).max(0);
        }
        self.player.remove_frost()?;
        if self.player.ticks_frozen > 0 {
            let on = self.support(movement_support::LEGACY_SUPPORT_OFFSET)?;
            let on_air = self.assets.registry.state(self.block(on)).is_none_or(|s| {
                matches!(
                    s.name.as_str(),
                    "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                )
            });
            self.player.try_add_frost(on_air)?;
        }
        if self.player.health.tick_count % 40 == 0
            && self.player.is_fully_frozen()
            && self.player.can_freeze()
        {
            self.freeze_damage()?;
        }
        Ok(())
    }
    /// The parts of a standstill's quiet box that do not move with the body: the block
    /// table's installation id and the position's bits.
    pub(super) fn inside_quiet_key(&self, at: Vec3) -> ([u64; 3], (usize, usize)) {
        (
            [at.x, at.y, at.z].map(f64::to_bits),
            (self.assets.registry.installation_id(), 0),
        )
    }
    /// Whether the quiet box kept for this body holds for a standstill at `at`.
    pub(super) fn inside_quiet_holds(&mut self, at: Vec3) -> bool {
        let (key, facts) = self.inside_quiet_key(at);
        let bounds = self.player.dimensions.bounds(at);
        self.player
            .inside_quiet
            .as_mut()
            .is_some_and(|quiet| quiet.holds(&*self.scene, bounds, key, facts))
    }
    /// Keeps that the cells around this body's box at `at` hold only air.
    pub(super) fn keep_inside_quiet(&mut self, at: Vec3) {
        let (key, facts) = self.inside_quiet_key(at);
        let bounds = self.player.dimensions.bounds(at);
        self.player.inside_quiet =
            crate::block_contact::QuietBox::learn(&*self.scene, bounds, key, facts).map(Box::new);
    }
    pub(super) fn effects_from_blocks(&mut self, pass: BlockPass) -> Result<()> {
        self.effects_from_blocks_for(pass, None)
    }
    pub(super) fn effects_from_blocks_for(
        &mut self,
        pass: BlockPass,
        from: Option<Vec3>,
    ) -> Result<()> {
        use horizon_world::entity_move::MovementRecord;
        thread_local! {
            static SCRATCH: std::cell::RefCell<(
                Vec<MovementRecord>,
                crate::fast_hash::FxHashSet<i64>,
                mod_api::InsideEffects,
            )> = std::cell::RefCell::new((
                Vec::new(),
                crate::fast_hash::FxHashSet::default(),
                mod_api::InsideEffects::default(),
            ));
        }
        let damage_only = pass != BlockPass::Client;
        let (mut movements, mut visited, mut effects) = SCRATCH.with(|cell| {
            let mut s = cell.borrow_mut();
            (
                std::mem::take(&mut s.0),
                std::mem::take(&mut s.1),
                std::mem::take(&mut s.2),
            )
        });
        struct Restore(
            Vec<MovementRecord>,
            crate::fast_hash::FxHashSet<i64>,
            mod_api::InsideEffects,
        );
        impl Drop for Restore {
            fn drop(&mut self) {
                self.0.clear();
                self.1.clear();
                let _ = self.2.take_planned();
                if self.0.capacity() <= 256 && self.1.capacity() <= 256 {
                    SCRATCH.with(|cell| {
                        let mut s = cell.borrow_mut();
                        *s = (
                            std::mem::take(&mut self.0),
                            std::mem::take(&mut self.1),
                            std::mem::take(&mut self.2),
                        );
                    });
                }
            }
        }
        let had_history = !self.player.history.records().is_empty();
        movements.clear();
        if from.is_none() {
            movements.extend(self.player.history.records().iter().copied());
            if pass != BlockPass::ServerStuck {
                self.player.history.clear();
            }
        }
        let position = self.player.position;
        match movements.last() {
            None => movements.push(MovementRecord {
                from: from.unwrap_or(self.player.old_position),
                to: position,
                original: None,
            }),
            Some(last) if last.to.distance_squared(position) > f64::from(9.999_999_4e-11_f32) => {
                movements.push(MovementRecord {
                    from: last.to,
                    to: position,
                    original: None,
                })
            }
            _ => {}
        }
        // isAffectedByBlocks: no physics for spectators.
        if self.player.spectator {
            drop(Restore(movements, visited, effects));
            return Ok(());
        }
        // Block.stepOn for the block under an entity on the ground:
        // MagmaBlock's hot floor hurts unless it steps carefully (sneaks).
        if self.player.ground.on_ground && pass != BlockPass::ServerStuck {
            let on = self.legacy_on_position()?;
            let state = self.block(on);
            let under = self.assets.registry.state(state);
            if let Some(block) = under {
                let contact = crate::block_contact::Contact {
                    entity: self.player.entity_id,
                    kind: "minecraft:player",
                    state,
                    position: on,
                };
                crate::block_contact::step_on(&block.name, contact);
                if let Some(step) =
                    crate::block_contact::step_parts(self.loop_context, contact, || {
                        (self.player.contact_body(), self.player.stuck_multiplier)
                    })
                {
                    self.player.velocity = step.velocity;
                    // Unlike makeStuckInBlock this affects only the next move:
                    // a step cannot change the landing or its impulse context.
                    self.player.stuck_multiplier = step.stuck;
                    if step.damage > 0.0 {
                        self.environment_hurt("minecraft:generic", step.damage)?;
                    }
                }
            }
            let magma = under.is_some_and(|s| s.name == "minecraft:magma_block");
            let slime = under.is_some_and(|s| s.name == "minecraft:slime_block");
            if magma && !self.player.shift_key_down {
                self.environment_hurt("minecraft:hot_floor", 1.0)?;
            }
            // TurtleEggBlock.stepOn: a step that is not careful may break an egg.
            if !self.player.shift_key_down {
                self.resources
                    .landing
                    .step_on(
                        self,
                        state,
                        on,
                        horizon_world::block_landing::LandingEntityKind::Player,
                    )
                    .map_err(|e| e.to_string())?;
            }
            // BrittleIceBlock.stepOn: the server's level only, and not inside
            // spawn protection.
            if !self.player.client_side
                && under.is_some_and(|s| s.name == "minecraft:brittle_ice")
                && !self.tag_items.is_some_and(|items| {
                    items
                        .entity_type_tags
                        .get("minecraft:does_not_break_brittle_ice")
                        .is_some_and(|kinds| kinds.contains("minecraft:player"))
                })
                && !self
                    .player
                    .spawn_protection
                    .is_some_and(|protection| protection.contains(on))
            {
                self.player.events.push(MotionEvent::Fall(
                    crate::landing::FallEvent::BrittleIceStep { position: on },
                ));
            }
            // SlimeBlock.stepOn: a slow walk on slime drags the horizontal
            // speed (the client moves its own player, so not the server's copy).
            if slime && !damage_only && !self.player.shift_key_down {
                let abs_delta_y = self.player.velocity.y.abs();
                if abs_delta_y < 0.1 {
                    let scale = 0.4 + abs_delta_y * 0.2;
                    self.player.velocity.x *= scale;
                    self.player.velocity.z *= scale;
                }
            }
        }
        visited.clear();
        let _ = effects.take_planned();
        // The server's early pass keeps the cells its sweep found; the damage pass over
        // the same moves takes them while the box, the moves and the blocks are the same (`block_contact::Share`).
        thread_local! {
            static KEPT_WALKS: std::cell::RefCell<Vec<crate::block_contact::KeptWalk>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        #[cfg(test)]
        let shared = !SHARE_OFF.get();
        #[cfg(not(test))]
        let shared = true;
        let share_on = pass != BlockPass::Client && shared;
        // A body whose one move is a standstill, in a box that was found to be air all around and whose cells were
        // not written since, finds no block to be inside of: the sweep is left out.
        #[cfg(test)]
        let quiet_allowed = !QUIET_OFF.get();
        #[cfg(not(test))]
        let quiet_allowed = true;
        let still_at = match movements.as_slice() {
            [m] if pass != BlockPass::Client && quiet_allowed && m.from == m.to => Some(m.to),
            _ => None,
        };
        let quiet = still_at.is_some_and(|at| self.inside_quiet_holds(at));
        let mut kept = if share_on && pass == BlockPass::ServerDamage {
            KEPT_WALKS.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
        } else {
            Vec::new()
        };
        // The early pass records into the buffer the last damage pass handed back (its allocation is kept from tick
        // to tick: a body that finds nothing would otherwise pay an allocation for the cells it keeps).
        let mut recorded = if share_on && pass == BlockPass::ServerStuck {
            KEPT_WALKS.with(|cell| {
                let mut walks = std::mem::take(&mut *cell.borrow_mut());
                walks.clear();
                walks
            })
        } else {
            Vec::new()
        };
        let sweep_result = if quiet {
            // The old way sweeps the same cells and visits none: a debug build checks it.
            #[cfg(debug_assertions)]
            {
                let inside = PlayerInside {
                    m: &mut *self,
                    pass,
                    melt_step: None,
                };
                debug_assert!(
                    crate::block_contact::finds_nothing(&inside, &movements),
                    "a body swept as quiet has a block to be inside of"
                );
            }
            #[cfg(test)]
            QUIET_SKIPPED.set(QUIET_SKIPPED.get() + 1);
            Ok(())
        } else {
            let mut inside = PlayerInside {
                m: self,
                pass,
                melt_step: None,
            };
            let mut share = match pass {
                BlockPass::ServerStuck if share_on => {
                    crate::block_contact::Share::Record(&mut recorded)
                }
                BlockPass::ServerDamage if share_on => crate::block_contact::Share::Replay {
                    kept: &mut kept,
                    next: 0,
                },
                _ => crate::block_contact::Share::Off,
            };
            crate::block_contact::sweep_movements_shared(
                &mut inside,
                &movements,
                &mut visited,
                &mut effects,
                &mut share,
            )
        };
        // The early pass's sweep of a standstill found no block at all: kept.
        if let Some(at) = still_at
            && !quiet
            && pass == BlockPass::ServerStuck
            && share_on
            && sweep_result.is_ok()
            && !recorded.is_empty()
            && recorded
                .iter()
                .all(crate::block_contact::KeptWalk::found_nothing)
        {
            self.keep_inside_quiet(at);
        }
        if share_on && pass == BlockPass::ServerStuck {
            KEPT_WALKS.with(|cell| *cell.borrow_mut() = recorded);
        } else if share_on && pass == BlockPass::ServerDamage {
            // Taken (or never kept): what is left is dropped, the buffer goes back empty for the next early pass.
            kept.clear();
            KEPT_WALKS.with(|cell| {
                let mut walks = cell.borrow_mut();
                if walks.capacity() < kept.capacity() {
                    *walks = std::mem::take(&mut kept);
                }
            });
        }
        let planned_list = effects.take_planned();
        // `applyEffectsFromBlocks` sums the tick's movement records for the
        // fall update it runs after the inside blocks.
        let fall_dy: f64 = movements.iter().map(|m| m.to.y - m.from.y).sum();
        // The water those moves touched, which the same walk tells the fall update of.
        let touched_water = pass == BlockPass::Client
            && had_history
            && (fall_dy < 0.0 || self.player.fall_distance > 0.0)
            && movements.iter().any(|m| self.move_touches_water(*m));
        drop(Restore(movements, visited, effects));
        sweep_result?;
        // `applyAndClear`: the plan applies in order, in this tick, until the
        // player dies. The engine's own effects (the powder snow's freeze and
        // extinguish) and the parts' typed writes flush together.
        for planned in planned_list {
            if self.player.health.dead_or_dying() {
                break;
            }
            use mod_api::{InsideEffect, PlannedInside};
            match planned {
                PlannedInside::Effect(InsideEffect::Freeze) => {
                    self.player.in_powder_snow = true;
                    if self.player.can_freeze() {
                        self.player.ticks_frozen = (self.player.ticks_frozen + 1)
                            .min(PlayerMotion::TICKS_REQUIRED_TO_FREEZE);
                    }
                }
                PlannedInside::Effect(InsideEffect::Extinguish) => {
                    self.player.fire_ticks = self.player.fire_ticks.min(0);
                }
                // The player's own ignition paths (the lava cauldron's arm) run in
                // the walk; no engine block queues the other types for it.
                PlannedInside::Effect(_) => {}
                PlannedInside::Write(write) => self.apply_entity_write(write)?,
            }
        }
        // `Entity.applyEffectsFromBlocks`: after the inside blocks, a locally
        // authoritative entity's fall from this tick's recorded moves is
        // updated and checked. A server's player gets its fall check per
        // client move instead (the ServerStuck/ServerDamage passes keep
        // theirs out of here).
        if pass == BlockPass::Client
            && had_history
            && self.locally_authoritative()?
            && !self.touching_unloaded_chunk()?
        {
            let on_ground = self.player.ground.on_ground;
            let pos = self.legacy_on_position()?;
            let state = self.block(pos);
            if touched_water {
                self.player
                    .fluids
                    .interaction
                    .visited_fluid_during_movement(horizon_world::fluid::FluidKind::Water);
            }
            self.check_fall_damage(fall_dy, on_ground, state, pos)?;
        }
        Ok(())
    }
    /// `Entity.checkInsideBlocks`' fluid half over one move: whether the player's box touches
    /// water on the way (`visitedFluidDuringMovement`).
    pub(super) fn move_touches_water(
        &mut self,
        movement: horizon_world::entity_move::MovementRecord,
    ) -> bool {
        use crate::block_contact::{FallBreak, FallCell};
        use horizon_world::fluid::FluidKind;
        let dimensions = self.player.dimensions;
        FallBreak::along(
            movement,
            |at| dimensions.bounds(at),
            |at| {
                let fluid = self.fluid_at(at);
                let water = matches!(fluid.kind(), FluidKind::Water | FluidKind::FlowingWater)
                    .then(|| fluid.height_at(self, [at.x, at.y, at.z]).ok())
                    .flatten();
                FallCell {
                    resets: false,
                    water: water.map(|height| FallCell::fluid_box(at, height)),
                }
            },
        )
        .water
    }
    /// `Entity.rideTick`: clear motion and run the passenger's base tick
    /// before the local player's flight toggle and travel.
    pub fn begin_passenger_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        self.player.is_passenger = true;
        self.player.velocity = Vec3::ZERO;
        self.player.old_position = self.player.position;
        self.player.health.advance_clock();
        self.player.was_in_powder_snow = self.player.in_powder_snow;
        self.player.in_powder_snow = false;
        self.player.shift_key_down = keys.shift;
        self.player.local_crouching = false;
        self.passenger_pose_tick()
    }

    /// `LivingEntity.aiStep`: travel before seating. The first walking tick
    /// inherits the resulting velocity, collision flags and sneak input.
    pub fn passenger_movement_tick(&mut self, keys: crate::sprint::Keys) -> Result<()> {
        if self.player.flying {
            let up = i32::from(keys.jump) - i32::from(keys.shift);
            self.player.velocity.y += f64::from(up as f32 * self.player.flying_speed * 3.0);
        } else if keys.shift && self.touching_swimmable_fluid() {
            self.player.velocity.y += f64::from(-0.04_f32);
        }
        let direction = keys.direction();
        self.player.move_vector = direction;
        let [x, z] = crate::input::modify_input(direction, None, None);
        self.player.applied_input = [x, z];
        self.player.jumping = keys.jump;
        if self.player.no_jump_delay > 0 {
            self.player.no_jump_delay -= 1;
        }
        self.player.drop_tiny_velocity();
        self.jump_phase()?;
        self.living_travel(
            &mut MoveGate::new(),
            Vec3::new(f64::from(x), 0.0, f64::from(z)),
        )?;
        self.passenger_block_effects_tick()
    }

    /// `LivingEntity.aiStep`: apply block contacts along the passenger's
    /// move, including powder snow, before the vehicle replaces its position.
    pub fn passenger_block_effects_tick(&mut self) -> Result<()> {
        if self.player.block_effects {
            self.apply_effects_from_blocks()?;
        }
        if !self.player.client_side {
            self.server_freezing()?;
        }
        // The vehicle moves the passenger between ticks: the next sweep starts here.
        self.player.old_position = self.player.position;
        Ok(())
    }
    /// The player's view of the shared inside walk: its box, its life, its
    /// blocks and shapes, and its own `entityInside` moments, which keep their
    /// existing code and queue into the shared collector instead of the
    /// hand-written group flush this replaces.
    pub(super) fn mod_block_inside(
        &mut self,
        state: BlockStateId,
        p: BlockPos,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) {
        let (Some((dimension, client_side)), Some(hooks)) = (
            crate::block_contact::inside_level(),
            crate::block_contact::HOOKS.get(),
        ) else {
            return;
        };
        if !(hooks.inside_listens)(state) {
            return;
        }
        // The part is told mid-walk, on the level random host, its whole callback
        // staged into a fresh collector and write list by the fire: only an
        // answering callback's writes join the walk, and a panic there is
        // contained, leaving the player's tick as it was.
        let mut staged = mod_api::InsideEffects::default();
        let mut writes = Vec::new();
        let mut level = crate::health::DamageLevel::of(
            &mut *self.scene,
            &self.assets.registry,
            self.tag_items,
            self.block_registries,
            self.damage_hooks,
        )
        .on_client(client_side);
        debug_assert_eq!(level.client_side(), client_side);
        (hooks.inside_fire)(
            &mut level,
            dimension,
            crate::block_contact::Contact {
                entity: self.player.entity_id,
                kind: "minecraft:player",
                state,
                position: p,
            },
            precise,
            &self.player.contact_body(),
            &mut staged,
            &mut writes,
        );
        if client_side {
            staged.retain_player_movement();
        } else {
            crate::block_contact::inside_written(state, p, writes);
        }
        effects.absorb_step(staged);
    }

    /// A typed entity write an `entity_inside` part queued, applied to this
    /// player inside its own tick, in the collector's flush order.
    pub(super) fn apply_entity_write(&mut self, write: mod_api::EntityWrite) -> Result<()> {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                self.player.velocity = self.player.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => self.player.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                self.make_stuck_in_block(triple(v));
            }
            // The damage source's entity row is the game's to resolve when the
            // write applies; the player's own hurt takes the amount.
            mod_api::EntityWrite::Hurt { amount, .. } => {
                self.environment_hurt("minecraft:generic", amount)?;
            }
            mod_api::EntityWrite::ResetFallDistance => self.player.fall_distance = 0.0,
            mod_api::EntityWrite::SetFireTicks(ticks) => self.player.fire_ticks = ticks,
            mod_api::EntityWrite::AddEffect {
                effect,
                duration,
                amplifier,
            } => {
                if let Some(id) = mod_api::__private::effect_key_id(effect) {
                    self.player.events.push(MotionEvent::InsideEffect {
                        id,
                        duration,
                        amplifier,
                    });
                }
            }
        }
        Ok(())
    }
    /// `HoneyBlock.entityInside`: a falling player touching a side of the block
    /// slides down it (`isSlidingDown`, `doSlideMovement`, `maybeDoSlideEffects`).
    pub(super) fn honey_block_inside(&mut self, pos: BlockPos) -> Result<()> {
        let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
        let new_delta_y = |dy: f64| (dy - 0.08) * f64::from(0.98_f32);
        let position = self.player.position;
        let velocity = self.player.velocity;
        if self.player.ground.on_ground
            || position.y > f64::from(pos.y) + 0.9375 - 1.0e-7
            || old_delta_y(velocity.y) >= -0.08
        {
            return Ok(());
        }
        let dx = (f64::from(pos.x) + 0.5 - position.x).abs();
        let dz = (f64::from(pos.z) + 0.5 - position.z).abs();
        let overlap = 0.4375 + f64::from(self.player.dimensions.width / 2.0);
        if !(dx + 1.0e-7 > overlap || dz + 1.0e-7 > overlap) {
            return Ok(());
        }
        // doSlideMovement
        let old = old_delta_y(velocity.y);
        if old < -0.13 {
            let factor = -0.05 / old;
            self.player.velocity =
                Vec3::new(velocity.x * factor, new_delta_y(-0.05), velocity.z * factor);
        } else {
            self.player.velocity = Vec3::new(velocity.x, new_delta_y(-0.05), velocity.z);
        }
        self.player.fall_distance = 0.0;
        // maybeDoSlideEffects: the sound, then the server's event 53.
        let random = &mut self.scene.random;
        let sound = random.next_int_bound(5).map_err(|e| format!("{e:?}"))? == 0;
        // Only the server broadcasts event 53 (`!level.isClientSide()`).
        let particles = !self.player.client_side
            && random.next_int_bound(5).map_err(|e| format!("{e:?}"))? == 0;
        // The server also checks the slide criterion every 20 game ticks,
        // including ticks without a sound or a particle event.
        let criterion = !self.player.client_side && self.scene.game_time % 20 == 0;
        if sound || particles || criterion {
            self.player.events.push(MotionEvent::HoneySlide {
                pos,
                sound,
                particles,
            });
        }
        Ok(())
    }
    /// `Entity.getInBlockState`: whether the block at the player's own position
    /// (its feet) is powder snow.
    pub(super) fn feet_in_powder_snow(&mut self) -> bool {
        let feet = BlockPos::containing(self.player.position);
        let state = self.assets.registry.state(self.block(feet));
        state.is_some_and(|s| s.name == "minecraft:powder_snow")
    }
    /// `Player.makeStuckInBlock` as a server's player sees it: its client
    /// moves it and applies the slowing, but the fall is forgotten and the
    /// impulse context ends here too.
    pub(super) fn server_stuck_in_block(&mut self) {
        if !self.player.flying {
            self.player.fall_distance = 0.0;
        }
        self.player.impulse.try_reset();
    }
    /// `Player.makeStuckInBlock`: the next move is scaled by `multiplier`
    /// (and the fall forgotten) unless flying; the impulse context resets
    /// either way.
    pub(super) fn make_stuck_in_block(&mut self, multiplier: Vec3) {
        if !self.player.flying {
            self.player.fall_distance = 0.0;
            self.player.stuck_multiplier = multiplier;
        }
        self.player.impulse.try_reset();
    }
    /// `LavaCauldronBlock.entityInside`: CLEAR_FREEZE, LAVA_IGNITE
    /// (`Entity.lavaIgnite`, 15 seconds) and then `Entity.lavaHurt` (lava,
    /// 4), as ordinary lava does to the player.
    pub(super) fn lava_cauldron_inside(&mut self) -> Result<()> {
        self.player.ticks_frozen = 0;
        self.player.ignite_for_ticks(300)?;
        if self.environment_hurt("minecraft:lava", 4.0)? {
            let pitch = 2.0 + self.player.random.next_float() * 0.4;
            self.player.events.push(MotionEvent::LavaBurn { pitch });
        }
        Ok(())
    }
    /// `LayeredCauldronBlock.entityInside`: on a server, a burning player
    /// asks for the cauldron's `handleEntityOnFireInside` (runBefore
    /// EXTINGUISH, so while still burning), then EXTINGUISH
    /// (`Entity.clearFire`) puts the fire out.
    pub(super) fn layered_cauldron_inside(&mut self, pos: BlockPos) {
        if self.player.fire_ticks > 0 && !self.player.spectator {
            self.player
                .events
                .push(MotionEvent::CauldronExtinguish { pos });
        }
        self.player.fire_ticks = self.player.fire_ticks.min(0);
    }
    /// `WebBlock.entityInside`: stuck at a quarter of the speed, half with
    /// the Weaving effect.
    pub(super) fn web_inside(&mut self) {
        let multiplier = if self.player.status.weaving {
            Vec3::new(0.5, 0.25, 0.5)
        } else {
            Vec3::new(0.25, f64::from(0.05_f32), 0.25)
        };
        self.make_stuck_in_block(multiplier);
    }
    /// `SweetBerryBushBlock.entityInside` for the player: slowed, and pricked
    /// (`sweetBerryBush` damage, 1) by a grown bush while its known movement
    /// is at least 0.003 on X or Z.
    pub(super) fn sweet_berry_bush_inside(&mut self, state: BlockStateId) -> Result<()> {
        self.make_stuck_in_block(Vec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32)));
        self.sweet_berry_bush_damage(state)
    }
    /// The server's half of `SweetBerryBushBlock.entityInside`: the prick.
    pub(super) fn sweet_berry_bush_damage(&mut self, state: BlockStateId) -> Result<()> {
        let age = self
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("age"))
            .map_or("0", |a| a.as_str());
        if age == "0" {
            return Ok(());
        }
        // Player.isClientAuthoritative: ServerPlayer.getKnownMovement, this
        // tick's movement.
        let known = self.player.position.subtract(self.player.old_position);
        if known.x * known.x + known.z * known.z > 0.0
            && (known.x.abs() >= f64::from(0.003_f32) || known.z.abs() >= f64::from(0.003_f32))
        {
            let id = self
                .resources
                .health
                .damage
                .id("minecraft:sweet_berry_bush")
                .ok_or("missing sweet_berry_bush damage type")?;
            self.player.events.push(MotionEvent::Health(
                crate::health::HealthEvent::SweetBerryBushDamage(1.0),
            ));
            let rules = self.scene.health_rules;
            self.player.hurt(
                &mut crate::health::DamageLevel::of(
                    self.scene,
                    &self.assets.registry,
                    self.tag_items,
                    self.block_registries,
                    self.damage_hooks,
                ),
                self.health,
                rules,
                id,
                1.0,
            )?;
        }
        Ok(())
    }
    /// `PowderSnowBlock.entityInside` for the player: stuck while the block
    /// at its feet is powder snow, with a snowflake now and then (server).
    pub(super) fn powder_snow_inside(&mut self, p: BlockPos) -> Result<()> {
        if !self.feet_in_powder_snow() {
            return Ok(());
        }
        self.make_stuck_in_block(Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)));
        // `ServerLevel.sendParticles` is server-only (`!level.isClientSide()`).
        if !self.player.client_side {
            self.powder_snow_snowflake(p);
        }
        Ok(())
    }
    /// `PowderSnowBlock.entityInside`'s server particle: one snowflake at
    /// the top of `p` when the player moved horizontally this tick.
    pub(super) fn powder_snow_snowflake(&mut self, p: BlockPos) {
        if !self.feet_in_powder_snow() {
            return;
        }
        // ServerPlayer.getKnownMovement: this tick's movement.
        let known = self.player.position.subtract(self.player.old_position);
        let random = &mut self.scene.random;
        if (known.x != 0.0 || known.z != 0.0) && random.next_boolean() {
            // Mth.randomBetween(random, -1, 1) * (1 / 12)
            let xa = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
            let za = (random.next_float() * 2.0 - 1.0) * 0.083_333_336_f32;
            self.player.events.push(MotionEvent::Snowflake {
                position: Vec3::new(
                    self.player.position.x,
                    f64::from(p.y + 1),
                    self.player.position.z,
                ),
                velocity: Vec3::new(f64::from(xa), f64::from(0.05_f32), f64::from(za)),
            });
        }
    }
}
