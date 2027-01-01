impl Game<'_> {
    /// `Entity.maxUpStep` for each body, read once: the attribute lookup
    /// needs the mutable body, and the push only needs the number.
    fn push_step_heights(&mut self) -> StepHeights {
        let player = self
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:step_height").ok())
            .map_or(0.6, |v| v as f32);
        let mut guests = horizon_client::fast_hash::FxHashMap::default();
        if let Some(host) = self.lan.as_ref() {
            guests.reserve(host.hub.guests.len());
            // A read: `PlayerMotion::attribute` takes `&self`, so no row is edited or noted written.
            for g in host.hub.guests.iter() {
                let step = g
                    .motion
                    .as_ref()
                    .and_then(|m| m.attribute("minecraft:step_height").ok())
                    .map_or(0.6, |v| v as f32);
                guests.insert(g.conn, step);
            }
        }
        StepHeights { player, guests }
    }

    /// The entities a moving block can run into: the window's player, the LAN
    /// guests in the level, then the mobs.
    fn push_targets(&self) -> impl Iterator<Item = MoveWho> + use<> {
        let player = self.player.is_some().then_some(MoveWho::Player);
        // Empty, and so unallocated, unless guests are here.
        let guests: Vec<MoveWho> = self.lan.as_ref().map_or_else(Vec::new, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && g.loaded && !g.dead)
                .map(|g| MoveWho::Guest(g.conn))
                .collect()
        });
        player
            .into_iter()
            .chain(guests)
            .chain(self.entity_handles().map(MoveWho::Entity))
    }

    /// What the push needs from one entity, or `None` when it is not pushed:
    /// removed, dead, a spectator, or (when `respect_piston_reaction` is true)
    /// ignores pistons. `pos` is the pushing block a body can stand on (none
    /// for a lid). Pistons and shulker boxes pass `true`; a shulker mob's lid
    /// uses its own exclusions (`lid_spares`) and passes `false`.
    fn push_body(
        &self,
        target: MoveWho,
        pos: Option<BlockPos>,
        steps: &StepHeights,
        respect_piston_reaction: bool,
    ) -> Option<Body> {
        match target {
            MoveWho::Player => {
                let p = self.player.as_ref()?;
                if p.spectator {
                    return None;
                }
                Some(Body {
                    bounds: p.bounds(),
                    position: p.position,
                    on_ground: p.ground.on_ground,
                    step_height: steps.player,
                    supported: pos.is_some() && p.ground.supporting_block == pos,
                })
            }
            MoveWho::Guest(conn) => {
                let host = self.lan.as_ref()?;
                let g = host.hub.guests.iter().find(|g| g.conn == conn)?;
                if g.dead || g.game_mode == 3 {
                    return None;
                }
                let p = g.position;
                Some(Body {
                    // `EntityDimensions.makeBoundingBox`: the width is halved as a float.
                    bounds: g.dimensions().bounds(Vec3::new(p[0], p[1], p[2])),
                    position: Vec3::new(p[0], p[1], p[2]),
                    on_ground: g.on_ground,
                    step_height: steps.guests.get(&conn).copied().unwrap_or(0.6),
                    supported: g
                        .motion
                        .as_ref()
                        .is_some_and(|m| pos.is_some() && m.ground.supporting_block == pos),
                })
            }
            MoveWho::Entity(handle) => {
                // A mob's `maxUpStep` reads its attribute map, which the
                // entity trait has no catalog for.
                let mob_step = match handle {
                    EntityHandle::Mob(i) => self
                        .mobs
                        .get(i)
                        .map(|m| m.max_up_step(&self.motion.attributes)),
                    _ => None,
                };
                with_entity!(self, handle, entity => {
                    if !entity.is_alive()
                        || (respect_piston_reaction
                            && entity.get_piston_push_reaction() == IgnoreEntity)
                    {
                        return None;
                    }
                    Some(Body {
                        bounds: Entity::bounds(entity),
                        position: entity.position(),
                        on_ground: entity.on_ground(),
                        step_height: mob_step.unwrap_or_else(|| entity.get_step_height()),
                        supported: pos.is_some_and(|pos| entity.is_supported_by(pos)),
                    })
                })
            }
        }
    }

    /// `Entity.move(MoverType.PISTON, movement)` for one pushed entity: the
    /// per-tick piston limit, then the block and world border collision scan.
    /// The move gate (arismoko/horizon#2414) is armed first, so a cancelled move spends none
    /// of the piston budget for this tick.
    fn move_pushed(
        &mut self,
        target: MoveWho,
        before: Aabb,
        at: [f64; 2],
        step_height: f32,
        on_ground: bool,
        movement: Vec3,
        piston_direction: Direction,
        pricked: &mut Vec<u32>,
    ) {
        let cause = MoverType::Piston;
        let mut gate = self.entity_move(target, cause, movement);
        if gate.skipped() {
            return;
        }
        let movement = gate.delta();
        if let MoveWho::Entity(EntityHandle::Mob(i)) = target
            && self.mobs[i].no_physics
        {
            let mob = &mut self.mobs[i];
            mob.horizontal_collision = false;
            mob.vertical_collision = false;
            mob.vertical_collision_below = false;
            if movement != Vec3::ZERO {
                self.apply_push(&mut gate, target, movement, Some(piston_direction));
            }
            let after = before.move_by(movement);
            self.piston_block_triggers(target, before, after);
            self.piston_cactus_contact(target, before, after, pricked);
            return;
        }
        let Some(limited) = self.limit_piston(target, movement) else {
            return;
        };
        // Only a locally simulated mob owns its fall and restitution.
        let mob = match target {
            MoveWho::Entity(EntityHandle::Mob(i)) if self.is_unoccupied_server_mob(i) => {
                Some((i, self.mobs[i].position))
            }
            _ => None,
        };
        // `limitPistonMovement` returns zero once the tick's budget is spent.
        if limited == Vec3::ZERO {
            // `Entity.move` stops there; `moveEntityByPiston` still applies
            // the block effects.
            if let Some((i, from)) = mob {
                self.finish_mob_move(i, limited, limited, Some(from));
            }
            if let MoveWho::Entity(EntityHandle::Tnt(i)) = target {
                let from = self.tnts[i].position;
                self.tnt_piston_block_effects(i, from);
            }
            if let MoveWho::Entity(EntityHandle::Falling(i)) = target {
                self.finish_falling_piston_move(i, before.min_position().y);
            }
            if let MoveWho::Entity(EntityHandle::Projectile(i)) = target {
                let at = self.creatures.projectiles[i].position;
                self.projectile_piston_block_effects(i, at);
            }
            if let MoveWho::Entity(EntityHandle::Orb(i)) = target {
                let at = self.orbs[i].position;
                self.orbs[i].stick_in_blocks(&self.world, self.res.facts(), at);
            }
            self.piston_block_triggers(target, before, before);
            self.piston_cactus_contact(target, before, before, pricked);
            self.release_after_block_move(target, Some(piston_direction));
            return;
        }
        // `Entity.move`: a projectile a cobweb or powder snow holds stops dead
        // (`setDeltaMovement(Vec3.ZERO)`); a piston's push is not scaled.
        let projectile_from = match target {
            MoveWho::Entity(EntityHandle::Projectile(i)) => {
                self.creatures.projectiles.update(i, |p| {
                    if p.stuck_speed.length_squared() > 1.0e-7 {
                        p.stuck_speed = Vec3::ZERO;
                        p.velocity = Vec3::ZERO;
                    }
                    Some((i, p.position))
                })
            }
            _ => None,
        };
        // An armor stand: the same, through its own move's multiplier step.
        if let MoveWho::Entity(EntityHandle::ArmorStand(i)) = target {
            self.armor_stands[i].unstick(limited, MoverType::Piston);
        }
        let orb_from = match target {
            MoveWho::Entity(EntityHandle::Orb(i)) => {
                self.orbs[i].unstick_for_piston();
                Some((i, self.orbs[i].position))
            }
            _ => None,
        };
        // Primed TNT: a `PISTON` move uses up a pending stuck multiplier
        // without scaling the push, and powder snow reads its fall.
        let tnt = match target {
            MoveWho::Entity(EntityHandle::Tnt(i)) => {
                let t = &mut self.tnts[i];
                t.take_stuck();
                Some((
                    i,
                    t.position,
                    t.powder_snow_subject(&self.loop_context),
                    t.collision_context(),
                ))
            }
            _ => None,
        };
        let falling = self.falling_snow_subject(target);
        let entities = self.pushed_entity_colliders(target);
        let resolved = with_piston_noclip(piston_direction, || {
            pushed_movement(
                &mut gate,
                SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: tnt.as_ref().map(|t| t.2).or(falling),
                },
                self.border.geometry(),
                at,
                before,
                limited,
                step_height,
                on_ground,
                tnt.as_ref().map(|t| t.3).or_else(|| {
                    falling
                        .map(|_| SceneCollisions::subject_context(falling, before.min_position().y))
                }),
                &entities,
            )
            .unwrap_or(Vec3::ZERO)
        });

        let tnt_from = tnt.map(|(i, from, ..)| (i, from));
        // Entity.move updates ground before its tiny-collision return.
        if let Some((i, _)) = mob
            && self.mobs[i].no_ai
        {
            self.mobs[i].on_ground = limited.y < 0.0 && limited.y != resolved.y;
        }
        // Only a locally simulated body uses its new landing surface for
        // restitution. Leave the client copy and occupied mob paths alone.
        let after_move =
            matches!(target, MoveWho::Entity(handle) if self.body_authority(handle) == Some(true));
        if mob.is_none() && !after_move {
            self.restitute_piston(target, limited, resolved);
        }
        let moved = resolved.length_squared() > 1.0e-7
            || limited.length_squared() - resolved.length_squared() < 1.0e-7;
        if moved {
            self.apply_push(&mut gate, target, resolved, Some(piston_direction));
        } else {
            // A move the collisions cut to nothing still ends in the check.
            self.release_after_block_move(target, Some(piston_direction));
        }
        with_piston_noclip(piston_direction, || {
            self.set_pushed_on_ground(target, limited, resolved);
        });
        // Restitution reads the new landing block even when the push was blocked.
        if let Some((i, from)) = mob {
            self.finish_mob_move(i, limited, resolved, Some(from));
        } else if after_move {
            self.restitute_piston(target, limited, resolved);
        }
        if let Some((i, from)) = tnt_from {
            self.finish_tnt_piston_move(i, from);
        }
        if let MoveWho::Entity(EntityHandle::Falling(i)) = target {
            self.finish_falling_piston_move(i, before.min_position().y);
        }
        if let Some((i, from)) = projectile_from {
            self.projectile_piston_block_effects(i, from);
        }
        if let Some((i, from)) = orb_from {
            self.orbs[i].stick_in_blocks(&self.world, self.res.facts(), from);
        }
        let after = if moved {
            before.move_by(resolved)
        } else {
            before
        };
        self.piston_block_triggers(target, before, after);
        self.piston_cactus_contact(target, before, after, pricked);
    }

    /// A mod's direct move only needs restitution here. Its own path
    /// already accounted for the blocks crossed during the move.
    fn restitute_mob_move(&mut self, i: usize, limited: Vec3, resolved: Vec3) {
        self.finish_mob_move(i, limited, resolved, None);
    }

    /// After restitution, `PistonMovingBlockEntity.moveEntityByPiston` calls
    /// `applyEffectsFromBlocks(previousPos, position)` even for a stopped push.
    fn finish_mob_move(
        &mut self,
        i: usize,
        limited: Vec3,
        resolved: Vec3,
        piston_from: Option<Vec3>,
    ) {
        let mut events = Vec::new();
        let mut mobs = self.mobs.lift();
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        // Restitution may call a block Part. Return both loans, including
        // their progressed state, before propagating a callback panic.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let world = self.mob_world_base(&[]);
            let mut level = horizon_client::health::DamageLevel::lent(
                &self.world,
                &self.pack.assets.registry,
                &mut lent,
                Some(world_items!(self)),
                Some(&self.pack.block_registries),
                &self.damage_hooks,
            )
            .with_attributes(&self.motion.attributes)
            .with_epoch(self.native_lifecycle.epoch())
            .with_entity_attachments(&self.entity_attachments);
            let mob = &mut mobs[i];
            mob.restitute_movement(&world, &mut level, limited, resolved);
            if let Some(from) = piston_from {
                let ground = if limited == Vec3::ZERO {
                    mob.on_ground
                } else {
                    mob.vertical_collision_below
                };
                mob.piston_moved_fall(&world, &mut level, from, ground, &mut events);
            }
        }));
        lent.give_back(&mut self.world);
        self.mobs
            .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
        if !events.is_empty()
            && let Err(e) = self.handle_mob_events(events)
        {
            log::warn!("Horizon: piston landing: {e}");
        }
    }

    /// `Entity.restituteMovementAfterCollisions` after a displacement, for a
    /// server entity (`canSimulateMovement`; a player's own client moves it):
    /// an axis the collision cut off stops (no entity bounces off walls), and
    /// a cut-off vertical push stops the fall or rise, except a fall onto
    /// slime fast enough to bounce. The bounce is of the entity's own
    /// velocity, scaled by the part of the push that was made. The ground
    /// flag is set by `set_pushed_on_ground`.
    fn restitute_piston(&mut self, target: MoveWho, limited: Vec3, resolved: Vec3) {
        let MoveWho::Entity(handle) = target else {
            return;
        };
        // `Mth.equal` horizontally, exact vertically, as `Entity.move` compares.
        let collided_x = (limited.x - resolved.x).abs() >= 1.0e-5;
        let collided_z = (limited.z - resolved.z).abs() >= 1.0e-5;
        let moved_vertically = limited.y.abs() > 0.0;
        let vertical = limited.y != resolved.y;
        if !(collided_x || collided_z || moved_vertically && vertical) {
            return;
        }
        let below = vertical && limited.y < 0.0;
        let blocks = world_movement!(self);
        with_entity_mut!(self, handle, entity => {
            let slime = below && {
                let p = crate::motion::legacy_block_support_at(
                    &self.world, blocks, entity.position(), entity.move_support(),
                );
                &*self.res.facts().get(self.world.block(p.x, p.y, p.z)).name == "minecraft:slime_block"
            };
            let velocity = entity.velocity_mut();
            if collided_x {
                velocity.x = 0.0;
            }
            if collided_z {
                velocity.z = 0.0;
            }
            if vertical {
                velocity.y = crate::entities::vertical_collision_velocity(
                    velocity.y, resolved.y, 0.04, below, slime,
                );
            }
        });
    }

    /// `Entity.move`: which copy updates support on a horizontal push.
    /// Boats follow their driver; living entities have separate simulation rules.
    fn body_authority(&self, handle: EntityHandle) -> Option<bool> {
        match handle {
            EntityHandle::Boat(i) => Some(self.boat_can_simulate_movement(self.boats[i].id)),
            EntityHandle::Item(_)
            | EntityHandle::Orb(_)
            | EntityHandle::Cart(_)
            | EntityHandle::Projectile(_)
            | EntityHandle::Rocket(_)
            | EntityHandle::Tnt(_)
            | EntityHandle::Falling(_)
            | EntityHandle::Trident(_) => {
                Some(!self.options.execution_role.is_client() && self.remote.is_none())
            }
            _ => None,
        }
    }

    fn is_unoccupied_server_mob(&self, i: usize) -> bool {
        let m = &self.mobs[i];
        !self.options.execution_role.is_client()
            && self.remote.is_none()
            && !m.extra.passenger
            && m.extra.mount.is_none()
            && m.rider.is_none()
            && m.extra.rider.is_none()
            && self.riding != Some(m.id)
            && self.lan.as_ref().is_none_or(|host| {
                !host
                    .hub
                    .guests
                    .iter()
                    .any(|g| host.hub.here(g) && g.vehicle == Some(m.id))
            })
    }

    /// What powder snow reads of a pushed vehicle or projectile: its fall.
    fn falling_snow_subject(&self, target: MoveWho) -> Option<PowderSnowSubject<'static>> {
        match target {
            MoveWho::Entity(
                handle @ (EntityHandle::Boat(_)
                | EntityHandle::Cart(_)
                | EntityHandle::Projectile(_)
                | EntityHandle::Trident(_)
                | EntityHandle::Rocket(_)),
            ) => Some(PowderSnowSubject::falling(
                with_entity!(self, handle, entity => entity.current_fall_distance()),
            )),
            _ => None,
        }
    }

    /// The end of a block's `Entity.move` push: updates collision flags
    /// (`horizontalCollision`, `verticalCollision`, `verticalCollisionBelow`)
    /// and ground support (`Entity.setOnGroundWithMovement`).
    fn set_pushed_on_ground(&mut self, target: MoveWho, wanted: Vec3, moved: Vec3) {
        let horizontal = horizon_world::entity_move::horizontal_axis_blocked(wanted.x, moved.x)
            || horizon_world::entity_move::horizontal_axis_blocked(wanted.z, moved.z);
        let vertical = wanted.y != moved.y;
        let below = vertical && wanted.y < 0.0;
        match target {
            MoveWho::Player => {
                let (world, collision) = (&self.world, self.collision);
                if let Some(p) = self.player.as_mut() {
                    p.collision.horizontal = horizontal;
                    if wanted.y.abs() > 0.0 || !p.server_copy {
                        p.collision.vertical = vertical;
                        p.collision.below = below;
                        let pos = p.position;
                        let bounds = p.bounds();
                        let mut scene = SceneCollisions {
                            world,
                            binding: collision,
                            subject: Some(p.powder_snow_subject()),
                        };
                        let _ = p.ground.set_with_movement(
                            below,
                            horizontal,
                            bounds,
                            Some(moved),
                            |feet| {
                                horizon_world::ground_support::find_supporting_block(
                                    &mut scene,
                                    CollisionContext::position(pos.y)
                                        .with_descending(p.shift_key_down)
                                        .with_entity_kind(
                                            horizon_world::collision_context::EntityContextKind::Player,
                                        ),
                                    pos,
                                    feet,
                                    1_000_000,
                                )
                            },
                        );
                    }
                }
            }
            MoveWho::Guest(conn) => {
                let (world, collision) = (&self.world, self.collision);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let vertical_update = (wanted.y.abs() > 0.0).then_some((vertical, below));
                host.hub.update_guest(conn, |g| {
                    g.horizontal_collision = horizontal;
                    if let Some((vertical, below)) = vertical_update {
                        g.vertical_collision = vertical;
                        g.vertical_collision_below = below;
                        g.on_ground = below;
                        g.rests_on_ground = below;
                    }
                    let descending = g.sneaking;
                    let exclusions = g.collision_exclusions.boxes();
                    if let Some(m) = g.motion.as_deref_mut() {
                        m.collision.horizontal = horizontal;
                        if let Some((vertical, below)) = vertical_update {
                            m.collision.vertical = vertical;
                            m.collision.below = below;
                            let pos = m.position;
                            let bounds = m.bounds();
                            let mut scene = SceneCollisions {
                                world,
                                binding: collision,
                                subject: Some(m.powder_snow_subject()),
                            };
                            let mut collisions = horizon_world::collision_exclusions::Excluding {
                                world: &mut scene,
                                boxes: exclusions,
                            };
                            let _ = m.ground.set_with_movement(
                                below,
                                horizontal,
                                bounds,
                                Some(moved),
                                |feet| {
                                    horizon_world::ground_support::find_supporting_block(
                                        &mut collisions,
                                        CollisionContext::position(pos.y)
                                            .with_descending(descending)
                                            .with_entity_kind(
                                                horizon_world::collision_context::EntityContextKind::Player,
                                            ),
                                        pos,
                                        feet,
                                        1_000_000,
                                    )
                                },
                            );
                        }
                    }
                });
            }
            MoveWho::Entity(handle) => {
                if let EntityHandle::Mob(i) = handle {
                    let authoritative =
                        !self.options.execution_role.is_client() && self.remote.is_none();
                    let mob = &mut self.mobs[i];
                    mob.horizontal_collision = horizontal;
                    if wanted.y.abs() > 0.0 || authoritative {
                        mob.vertical_collision = vertical;
                        mob.vertical_collision_below = below;
                    }
                }
                // Entity.move: a non-authoritative copy updates the flag only
                // on a vertical request, not on a horizontal or zero move.
                if wanted.y == 0.0 && self.body_authority(handle) == Some(false) {
                    return;
                }
                let on_ground = below;
                let mut scene = SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: match handle {
                        EntityHandle::Tnt(i) => {
                            Some(self.tnts[i].powder_snow_subject(&self.loop_context))
                        }
                        _ => self.falling_snow_subject(target),
                    },
                };
                with_entity_mut!(self, handle, entity => {
                    entity.set_piston_on_ground(on_ground);
                    entity.refresh_move_support(&mut scene, Some(moved));
                });
            }
        }
    }

    /// `Entity.limitPistonMovement`: each axis may travel at most 0.51 blocks
    /// per game tick, and a move touches only its first non-zero axis.
    pub(super) fn limit_piston(&mut self, target: MoveWho, movement: Vec3) -> Option<Vec3> {
        use horizon_client::join_seq::Joined as _;
        let time = self.world.game_time;
        let limit = |state: &mut PistonMovement| state.limit(movement, || Ok::<i64, ()>(time)).ok();
        let body = match target {
            MoveWho::Player => return limit(&mut self.player.as_mut()?.piston),
            MoveWho::Guest(conn) => {
                if let Some(motion) = self.lan.as_mut()?.hub.guests.motion_mut(conn) {
                    return limit(&mut motion.piston);
                }
                PistonBody::Guest(conn)
            }
            MoveWho::Entity(EntityHandle::Mob(i)) => return limit(&mut self.mobs[i].piston),
            MoveWho::Entity(h) => PistonBody::Listed(with_entity!(self, h, e => e.join_seq())),
        };
        let deltas = &mut self.persist.piston_deltas;
        if deltas.tick != time {
            deltas.tick = time;
            deltas.moves.clear();
        }
        limit(deltas.moves.entry(body).or_default())
    }

    fn apply_push(
        &mut self,
        gate: &mut MoveGate,
        target: MoveWho,
        movement: Vec3,
        piston_direction: Option<Direction>,
    ) {
        if gate.skipped() {
            return;
        }
        let id = match target {
            MoveWho::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.position = p.position.add_vector(movement);
                }
                u32::try_from(self.own_entity_id()).ok()
            }
            MoveWho::Guest(conn) => self.lan.as_mut().and_then(|host| {
                host.hub.update_guest(conn, |g| {
                    // The body and the hub's copy of its position move together:
                    // `leave_guest` writes the body back over the hub's.
                    for (slot, delta) in g.position.iter_mut().zip(movement.components()) {
                        *slot += delta;
                    }
                    if let Some(m) = g.motion.as_deref_mut() {
                        m.position = m.position.add_vector(movement);
                    }
                    g.entity_id as u32
                })
            }),
            MoveWho::Entity(handle) => {
                let id = with_entity_mut!(self, handle, entity => {
                    entity.move_entity(gate, movement);
                    entity.id()
                });
                self.release_after_block_move(target, piston_direction);
                Some(id)
            }
        };
        // `Entity.move` by the piston is one `setPos`.
        if let Some(id) = id {
            self.entity_section_moved_id(id);
            self.tell_entity_sections();
        }
    }

    /// `AbstractArrow.move` with a mover other than the arrow itself (a
    /// piston, a shulker lid): after `Entity.move`, whether or not it went
    /// anywhere, a stuck arrow or trident with nothing to collide with within
    /// 0.06 starts falling (`shouldFall`, `startFalling`). Its own tick only
    /// checks once the block at its position changes, a tick later.
    fn release_after_block_move(&mut self, target: MoveWho, piston_direction: Option<Direction>) {
        let MoveWho::Entity(handle) = target else {
            return;
        };
        let Some(bounds) = with_entity!(self, handle, entity => entity.piston_release_bounds())
        else {
            return;
        };
        let no_block_collision = {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            // AbstractArrow.move calls shouldFall before moveEntityByPiston
            // clears NOCLIP, even when the push was limited to zero.
            let mut clear = || no_collision_empty(&mut scene, bounds);
            match piston_direction {
                Some(direction) => with_piston_noclip(direction, clear),
                None => clear(),
            }
        };
        with_entity_mut!(self, handle, entity => {
            entity.release_after_piston(no_block_collision)
        });
    }

    /// `causeBounce`: a slime block sets the velocity along the movement axis.
    fn bounce(&mut self, target: MoveWho, movement: Direction) {
        match target {
            MoveWho::Player => {
                if let Some(p) = self.player.as_mut() {
                    p.velocity = piston_push::bounce_velocity(movement, p.velocity);
                }
            }
            MoveWho::Guest(conn) => {
                if let Some(host) = self.lan.as_mut()
                    && let Some(motion) = host.hub.guests.motion_mut(conn)
                {
                    motion.velocity = piston_push::bounce_velocity(movement, motion.velocity);
                }
            }
            MoveWho::Entity(handle) => {
                with_entity_mut!(self, handle, entity => Entity::piston_slime_bounce(entity, movement))
            }
        }
    }
}
