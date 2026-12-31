impl Game<'_> {
    /// Push whatever this tick's moving pistons ran into, in the order the
    /// pistons ticked: vanilla pushes from each block entity's own tick, so a
    /// pushed entity collides with the moving blocks that ticked before it at
    /// their new progress and with the ones after it at their old one
    /// (`PistonMovingBlockEntity.getCollisionShape` reads `progress`). The
    /// collision view (`World::moving_pistons`, last synced before these
    /// ticks) takes each piston's new progress right after its own push: a
    /// TNT duper's TNT stops at the block that has not moved yet (#11399).
    pub(super) fn push_piston_entities(&mut self, pushes: Vec<Push>) {
        // Nothing pushed (the tick of almost every level): there is no body to read the step height
        // of, no push to run, and no vehicle pricked. Reading every guest's step height here cost a
        // visit of every player each tick.
        if pushes.is_empty() {
            return;
        }
        let mut pricked = Vec::new();
        self.push_piston_entities_in(pushes, &mut pricked);
        self.hurt_cactus_pricked_vehicles(pricked);
    }

    /// Carry vehicles pricked by cactus across split runs. The movement
    /// budget lives with the level, shared with `EntityRef::displace`.
    pub(super) fn push_piston_entities_in(&mut self, pushes: Vec<Push>, pricked: &mut Vec<u32>) {
        if pushes.is_empty() {
            return;
        }
        let steps = self.push_step_heights();
        // With a chunk alias a moving piston is kept at its stored position: it pushes at the
        // alias its players are at, or one beside a player at an alias pushed nothing.
        let stored: Vec<BlockPos> = pushes.iter().map(|push| push.0).collect();
        let mut pushes = pushes;
        let viewers = self.alias_viewers();
        if !viewers.is_empty() {
            for push in &mut pushes {
                let (x, y, z) = self.in_view(&viewers, (push.0.x, push.0.y, push.0.z));
                push.0 = BlockPos::new(x, y, z);
            }
        }
        let targets = self.piston_push_targets(&pushes, &steps);
        let index = self.piston_index();
        for (push, pos) in pushes.into_iter().zip(stored) {
            self.push_for_piston(push, &targets, &steps, pricked);
            self.advance_piston_collision(pos, &index);
        }
    }

    fn piston_index(&self) -> PistonIndex {
        // Where each moving piston first sits in both lists, so a clock of a
        // thousand pistons doesn't scan them a thousand times a tick.
        let mut index = PistonIndex::default();
        for (i, (p, _)) in self.block_ticks.moving_pistons.iter().enumerate() {
            index.ticked.entry(*p).or_insert(i);
        }
        for (i, (p, _)) in self.world.moving_pistons.iter().enumerate() {
            index.drawn.entry(*p).or_insert(i);
        }
        index
    }

    /// `Minecraft.tick`: `ClientLevel.tickBlockEntities` pushes every colliding
    /// entity (local player and other bodies interleaved in per-piston ticker
    /// order) after `ClientLevel.tickEntities` and before `LocalPlayer.sendChanges`.
    pub(super) fn push_remote_piston_entities(&mut self) -> horizon_client::Result<()> {
        let pushes = std::mem::take(&mut self.block_ticks.piston_pushes);
        if pushes.is_empty() {
            return Ok(());
        }
        let steps = self.push_step_heights();
        let targets = self.piston_push_targets(&pushes, &steps);
        if !targets.is_empty() {
            let mut pricked = Vec::new();
            let index = self.piston_index();
            for push in pushes {
                self.sweep_piston(
                    push,
                    &targets,
                    &steps,
                    |game, target, body, delta, direction| {
                        if target == MoveWho::Player {
                            with_piston_noclip(direction, || game.piston_move_player(delta))
                        } else {
                            game.move_pushed(
                                target,
                                body.bounds,
                                [body.position.x, body.position.z],
                                body.step_height,
                                body.on_ground,
                                delta,
                                direction,
                                &mut pricked,
                            );
                            Ok(())
                        }
                    },
                )?;
                self.advance_piston_collision(push.0, &index);
            }
            self.hurt_cactus_pricked_vehicles(pricked);
            self.process_level_events()?;
        }
        self.sync_moving_pistons();
        Ok(())
    }

    fn piston_move_player(&mut self, movement: Vec3) -> horizon_client::Result<()> {
        let riding = self.riding.is_some();
        let entities = self.player_entity_collisions();
        let player = self.player.as_mut().expect("selected player");
        player.client_side = true;
        player.is_passenger = riding;
        let before = player.position;
        MotionWorld {
            entities: &entities,
            player,
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            tag_items: None,
            block_registries: None,
        }
        .piston_push(movement)?;
        let moved = before.vector_to(player.position);
        self.avatar.add_walked(moved.x as f32, moved.z as f32);
        // EntityRenderer.extractRenderState interpolates to the live position.
        // Shift only the endpoint, keeping the crouch offset and the walk cycle
        // already computed by LivingEntity.tick. Replay owns its own model.
        if !self.replay.playing()
            && let Some(model) = &mut self.player_model
        {
            model.position = model.position.add_vector(moved);
        }
        Ok(())
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for a boat or a
    /// minecart: every cactus its box touches on the way from `start` to
    /// `end` pricks it (`CactusBlock.entityInside`, `Entity.checkInsideBlocks`
    /// over the box less 1e-5), even when the push moved it nowhere. The hurt
    /// waits for the end of the tick's pushes, whose targets are found first.
    fn piston_cactus_contact(
        &self,
        target: MoveWho,
        start: Aabb,
        end: Aabb,
        pricked: &mut Vec<u32>,
    ) {
        let id = match target {
            MoveWho::Entity(EntityHandle::Boat(i)) => self.boats[i].id,
            MoveWho::Entity(EntityHandle::Cart(i)) => self.carts[i].id,
            _ => return,
        };
        let eps = f64::from(1.0e-5_f32);
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let facts = self.res.facts();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    if &*facts.get(self.world.block(x, y, z)).name == "minecraft:cactus" {
                        pricked.push(id);
                    }
                }
            }
        }
    }

    /// `Entity.hurt(cactus, 1)` for the vehicles `piston_cactus_contact`
    /// found, in the order of their pushes (`VehicleEntity.hurtServer`: one
    /// more point of damage; a vehicle a piston pushes in a chunk that does
    /// not tick entities never wears it off, so the fifth breaks it).
    pub(super) fn hurt_cactus_pricked_vehicles(&mut self, pricked: Vec<u32>) {
        for id in pricked {
            if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                self.hurt_boat(i, 1.0, false);
            } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                self.hurt_cart(i, 1.0, false, false, CartHit::default());
            }
        }
    }

    /// The bodies any of this tick's moving blocks can reach, in
    /// `push_targets` order. A moving block's box sits within a block of its
    /// position and sweeps at most one more, so every box a push tests (its
    /// search area, a honey block's sticky area) lies inside the block grown
    /// by 2. Only the pushed body moves during the pushes, so a body outside
    /// all of those at the start is never reached: its box is read once a
    /// tick instead of once per moving block.
    fn piston_push_targets(&self, pushes: &[Push], steps: &StepHeights) -> Vec<MoveWho> {
        let Some(reach) = pushes
            .iter()
            .map(|&(pos, ..)| piston_reach(pos))
            .reduce(|a, b| a.union_bounds(b))
        else {
            return Vec::new();
        };
        let at = pushes[0].0;
        self.push_targets()
            .filter(|&target| {
                self.push_body(target, Some(at), steps, true)
                    .is_some_and(|body| body.bounds.intersects(reach))
            })
            .collect()
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks(previousPos, position)`
    /// for projectile `i`: a cobweb (`WebBlock.entityInside`) or powder snow
    /// (`PowderSnowBlock.entityInside`) its box met on the way makes it stuck
    /// (`makeStuckInBlock`), the last one met deciding. A push moves along one
    /// axis, so the boxes it started and ended in cover the blocks it crossed.
    fn projectile_piston_block_effects(&mut self, i: usize, from: Vec3) {
        let p = &self.creatures.projectiles[i];
        // `Entity.isAffectedByBlocks`: nothing acts on an arrow without physics.
        if p.arrow.as_ref().is_some_and(|a| a.no_physics) {
            return;
        }
        let end = p.aabb();
        let offset = from.subtract(p.position);
        let start = end.move_by(offset);
        let (lo, hi) = (
            Vec3::new(
                start.min_position().x.min(end.min_position().x) + 1.0e-5,
                start.min_position().y.min(end.min_position().y) + 1.0e-5,
                start.min_position().z.min(end.min_position().z) + 1.0e-5,
            ),
            Vec3::new(
                start.max_position().x.max(end.max_position().x) - 1.0e-5,
                start.max_position().y.max(end.max_position().y) - 1.0e-5,
                start.max_position().z.max(end.max_position().z) - 1.0e-5,
            ),
        );
        let mut stuck = None;
        for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
            for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                    let name = &self.res.facts().get(self.world.block(x, y, z)).name;
                    if let Some(s) = horizon_client::projectiles::stuck_speed_of(name) {
                        stuck = Some(s);
                    }
                }
            }
        }
        if let Some(stuck) = stuck {
            self.creatures
                .projectiles
                .update(i, |p| p.stuck_speed = stuck);
        }
        // The honey (`HoneyBlock.entityInside`) and bubble columns
        // (`Projectile.onInsideBubbleColumn` / `onAboveBubbleColumn`) it went
        // through act on every projectile, arrows and llama spit included,
        // whatever its own tick applies: once each, in the sweep's order. A
        // stuck arrow isn't pushed by a column (`AbstractArrow`'s overrides
        // return when `isInGround`), as in its own tick.
        let stuck_arrow = self.creatures.projectiles[i]
            .arrow
            .as_ref()
            .is_some_and(|a| a.in_ground);
        {
            let (world, registry, facts, collision) = (
                &self.world,
                &self.pack.assets.registry,
                self.res.facts(),
                self.collision,
            );
            let tops = self.creatures.projectiles.update(i, |p| {
                p.bubble_surfaces.clear();
                p.bubble_columns_since(
                    from,
                    |at| {
                        horizon_client::motion::bubble_column_at(
                            world,
                            registry,
                            facts,
                            collision,
                            BlockPos::new(at[0], at[1], at[2]),
                        )
                        .map(|c| (c.drag, c.surface))
                    },
                    |at| {
                        &*facts.get(world.block(at[0], at[1], at[2])).name
                            == "minecraft:honey_block"
                    },
                    !stuck_arrow,
                );
                std::mem::take(&mut p.bubble_surfaces)
            });
            if self.remote.is_none() {
                for [x, y, z] in tops {
                    self.bubble_column_particles(BlockPos::new(x, y, z));
                }
            }
        }
    }

    /// `moveEntityByPiston`'s `applyEffectsFromBlocks` for the entity-sensing
    /// blocks (pressure plates, tripwires, buttons, detector rails): the ones
    /// the pushed box covered, from `start` to `end`, sense it during the push
    /// (`entityInside`). So a plate a push carried an entity onto powers its
    /// neighbours before the piston pushes the next entity; the tick's
    /// entity-inside pass would only see it after the pistons. A push moves
    /// along one axis, so its two boxes cover the blocks it crossed. A falling
    /// block breaks the frogspawn there.
    fn piston_block_triggers(&mut self, target: MoveWho, start: Aabb, end: Aabb) {
        let falling = matches!(target, MoveWho::Entity(EntityHandle::Falling(_)));
        let eps = 1.0e-5;
        let (a, b) = (start.min_position(), end.min_position());
        let lo = Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let (a, b) = (start.max_position(), end.max_position());
        let hi = Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z));
        let behaviours = self.res.behaviours();
        let mut sensing = Vec::new();
        let mut broken = Vec::new();
        for x in (lo.x + eps).floor() as i32..=(hi.x - eps).floor() as i32 {
            for y in (lo.y + eps).floor() as i32..=(hi.y - eps).floor() as i32 {
                for z in (lo.z + eps).floor() as i32..=(hi.z - eps).floor() as i32 {
                    let state = self.world.block(x, y, z);
                    if behaviours.senses_entities(state) {
                        sensing.push(BlockPos::new(x, y, z));
                    } else if falling && behaviours.breaks_for_falling_block(state) {
                        broken.push(BlockPos::new(x, y, z));
                    }
                }
            }
        }
        if !sensing.is_empty() {
            self.with_level(|b, level, ticks| {
                for pos in sensing {
                    b.entity_inside(level, ticks, pos);
                }
            });
        }
        if let MoveWho::Entity(EntityHandle::Falling(i)) = target
            && !broken.is_empty()
        {
            let f = self.falling[i].clone();
            self.falling_block_breaks(&f, broken);
        }
    }

    /// `Entity.collide`'s `getEntityCollisions` for a body a piston or a
    /// shulker lid pushes: the entities it can collide with
    /// (`canCollideWith`, which for every mover but a vehicle is
    /// `canBeCollidedWith`): a boat, a living shulker, a happy ghast held
    /// still. A pushed boat or minecart collides by `canVehicleCollide`
    /// instead, which this doesn't cover. Players take only the mod solids
    /// here; the ordinary player tick handles vanilla entity collisions.
    fn pushed_entity_colliders(&self, target: MoveWho) -> Vec<Aabb> {
        match target {
            MoveWho::Entity(EntityHandle::Boat(_) | EntityHandle::Cart(_)) => Vec::new(),
            MoveWho::Entity(handle) => {
                let own = with_entity!(self, handle, entity => Entity::bounds(entity));
                let mut boxes = self.item_entity_collisions();
                boxes.retain(|b| *b != own);
                boxes
            }
            MoveWho::Player => {
                let mut boxes = Vec::new();
                self.add_player_mod_boxes(&mut boxes, self.own_entity_id() as u32, self.riding);
                boxes
            }
            MoveWho::Guest(conn) => {
                let mut boxes = Vec::new();
                if let Some(g) = self.command_guest(conn) {
                    self.add_player_mod_boxes(&mut boxes, g.entity_id as u32, g.vehicle);
                }
                boxes
            }
        }
    }

    /// The collision view of the moving piston at `pos` takes the progress
    /// its tick gave it. One no longer moving keeps its entry until
    /// `sync_moving_pistons`.
    fn advance_piston_collision(&mut self, pos: BlockPos, index: &PistonIndex) {
        let ticked = &self.block_ticks.moving_pistons;
        // The index holds while the pushes leave both lists as they were;
        // otherwise the first match is searched for, as before.
        let found = index
            .ticked
            .get(&pos)
            .filter(|&&i| ticked.get(i).is_some_and(|(p, _)| *p == pos))
            .copied()
            .or_else(|| ticked.iter().position(|(p, _)| *p == pos));
        let Some(state) = found.map(|i| ticked[i].1.shape_state()) else {
            return;
        };
        let at = [pos.x, pos.y, pos.z];
        let drawn = &mut self.world.moving_pistons;
        let slot = index
            .drawn
            .get(&at)
            .filter(|&&i| drawn.get(i).is_some_and(|(p, _)| *p == at))
            .copied()
            .or_else(|| drawn.iter().position(|(p, _)| *p == at));
        if let Some(i) = slot {
            drawn[i].1 = state;
        }
    }

    fn push_for_piston(
        &mut self,
        push: Push,
        targets: &[MoveWho],
        steps: &StepHeights,
        pricked: &mut Vec<u32>,
    ) {
        let Ok(()) = self.sweep_piston(
            push,
            targets,
            steps,
            |game, target, body, delta, direction| {
                game.move_pushed(
                    target,
                    body.bounds,
                    [body.position.x, body.position.z],
                    body.step_height,
                    body.on_ground,
                    delta,
                    direction,
                    pricked,
                );
                Ok::<_, std::convert::Infallible>(())
            },
        );
    }

    /// `PistonMovingBlockEntity.moveCollidedEntities` and `moveStuckEntities`.
    /// Each move uses its body's own physics, including the reverse correction.
    fn sweep_piston<E>(
        &mut self,
        (pos, piston, new_progress): Push,
        targets: &[MoveWho],
        steps: &StepHeights,
        mut move_by: impl FnMut(&mut Self, MoveWho, Body, Vec3, Direction) -> Result<(), E>,
    ) -> Result<(), E> {
        let delta_progress = f64::from(new_progress - piston.progress);
        if delta_progress <= 0.0 {
            return Ok(());
        }
        let Some(bindings) = self.collision.pistons() else {
            return Ok(());
        };
        let Ok(state) = bindings.collision_related_state(piston.shape_state()) else {
            return Ok(());
        };
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let Ok(shape) = self
            .collision
            .collision_shape(&mut scene, state, [pos.x, pos.y, pos.z])
        else {
            return Ok(());
        };
        if shape.is_empty() {
            return Ok(());
        }
        let movement = piston.movement_direction();
        let boxes = shape.boxes();
        let facts = self.res.facts();
        let slime = &*facts.get(piston.moved_state).name == "minecraft:slime_block";
        let honey = &*facts.get(piston.moved_state).name == "minecraft:honey_block";
        // `moveStuckEntities` asks the moved state's own top for its box.
        let sticky_top = if honey {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            self.collision
                .collision_shape(&mut scene, piston.moved_state, [pos.x, pos.y, pos.z])
                .ok()
                .and_then(|s| s.bounds())
                .map_or(0.0, |b| b.max_position().y)
        } else {
            0.0
        };

        let search = shape.bounds().map(|bounds| {
            piston_push::movement_search_area(
                piston_push::move_by_position_and_progress(pos, bounds, piston.shape_state()),
                movement,
                delta_progress,
            )
        });
        for &target in targets {
            let Some(body) = self.push_body(target, Some(pos), steps, true) else {
                continue;
            };
            // `level.getEntities(null, area)`: a body outside the search area
            // meets none of the boxes (each sweeps a slab inside it) and is
            // not on a slime block, so it is skipped before the box math.
            if search.is_some_and(|area| !area.intersects(body.bounds)) {
                continue;
            }
            let amount = piston_push::collided_amount(
                boxes,
                pos,
                piston.shape_state(),
                new_progress,
                movement,
                body.bounds,
            );
            if slime && search.is_some_and(|area| area.intersects(body.bounds)) {
                self.bounce(target, movement);
            }
            if amount > 0.0 {
                let step = piston_push::step_vector(movement);
                move_by(self, target, body, step.scale(amount), movement)?;
                // `fixEntityWithinPistonBase`: a retracting source piston drags
                // an entity that is still inside its own block.
                if !piston.extending
                    && piston.source
                    && let Some(after) = self.push_body(target, Some(pos), steps, true)
                    && let Some(fix) = piston_push::fix_within_piston_base(
                        pos,
                        after.bounds,
                        movement,
                        delta_progress,
                    )
                {
                    let back = piston_push::step_vector(movement.opposite());
                    move_by(self, target, after, back.scale(fix), movement)?;
                }
            }
        }
        // Vanilla selects honey passengers after all collided entities have moved.
        if honey && movement.normal()[1] == 0 {
            let area = piston_push::sticky_area(pos, piston.shape_state(), sticky_top);
            for &target in targets {
                let Some(body) = self.push_body(target, Some(pos), steps, true) else {
                    continue;
                };
                if piston_push::sticky_entity_selected(
                    area,
                    body.bounds,
                    horizon_world::level::data::PushReaction::PushPull,
                    body.on_ground,
                    body.supported,
                    body.position,
                ) {
                    move_by(
                        self,
                        target,
                        body,
                        piston_push::step_vector(movement).scale(delta_progress),
                        movement,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// `Block.pushEntitiesUp(old, new, level, pos)` for the block now at `pos`
    /// (`FarmlandBlock.turnToBaseBlock`, `PathBlock.turnToBaseBlock`): every body
    /// touching the collision that the new state adds over `old` is lifted
    /// onto it with `teleportRelative`, no collision scan.
    pub(super) fn push_entities_up(
        &mut self,
        pos: BlockPos,
        old: horizon_world::registry::BlockStateId,
    ) {
        let new = self.world.block(pos.x, pos.y, pos.z);
        if new == old {
            return;
        }
        let at = [pos.x, pos.y, pos.z];
        let shape = |state| {
            let mut scene = SceneCollisions {
                world: &self.world,
                binding: self.collision,
                subject: None,
            };
            self.collision.collision_shape(&mut scene, state, at).ok()
        };
        let (Some(old_shape), Some(new_shape)) = (shape(old), shape(new)) else {
            return;
        };
        let Ok(added) = old_shape.join_unoptimized(&new_shape, ShapeOp::ONLY_SECOND) else {
            return;
        };
        let added = added.moved(Vec3::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
        ));
        let Some(bounds) = added.bounds() else {
            return;
        };
        let steps = self.push_step_heights();
        for target in self.push_targets() {
            let Some(body) = self.push_body(target, Some(pos), &steps, true) else {
                continue;
            };
            if !body.bounds.intersects(bounds) {
                continue;
            }
            let dy = added.collide(Axis::Y, body.bounds.move_by(Vec3::new(0.0, 1.0, 0.0)), -1.0);
            // `teleportRelative`, a position assignment the design excludes
            // from `entity_move` (arismoko/horizon#2414): a pending gate, never armed.
            self.apply_push(
                &mut MoveGate::new(),
                target,
                Vec3::new(0.0, 1.0 + dy, 0.0),
                None,
            );
        }
    }
}

/// Broad phase for both the moving face and the honey passenger box.
fn piston_reach(pos: BlockPos) -> Aabb {
    let low = Vec3::from_block(pos);
    Aabb::new(
        low.add_vector(Vec3::new(-2.0, -2.0, -2.0)),
        low.add_vector(Vec3::new(3.0, 3.0, 3.0)),
    )
}

/// `Entity.move(MoverType.PISTON, movement)` for a pushed body: the movement
/// it makes. The world's blocks stop it, and so does the world border:
/// `Entity.collectCollidersIgnoringWorldBorder` adds the border's walls when
/// the body is inside close to the border, as ordinary movement does. The
/// `gate` is the push's armed move gate (arismoko/horizon#2414); the resolve goes through it.
fn pushed_movement<W>(
    gate: &mut MoveGate,
    blocks: W,
    border: &BorderGeometry,
    at: [f64; 2],
    before: Aabb,
    movement: Vec3,
    step_height: f32,
    on_ground: bool,
    context: Option<CollisionContext<'_>>,
    entities: &[Aabb],
) -> horizon_client::Result<Vec3>
where
    W: BlockCollisionWorld<Error = std::io::Error> + EntityMovementWorld<Error = std::io::Error>,
{
    // Without the entity's own context, the one `resolve` reads at its feet.
    let context = context.unwrap_or_else(|| CollisionContext::position(before.min_position().y));
    let mut collisions = EntityCollisions::with_border(blocks, border, at);
    collisions.entities = entities;
    horizon_client::move_gate::entities_resolve_with_context(
        gate,
        &mut collisions,
        before,
        movement,
        step_height,
        on_ground,
        context,
    )
}
