/// Whether this projectile still lives its list's tick: an arrow's state was
/// not removed. A thrown projectile leaves its list through the batch's own
/// keep flags, not a field of its own.
fn shot_alive(shot: &Projectile) -> bool {
    shot.arrow.as_ref().is_none_or(|a| !a.removed)
}

fn item_contact_body(item: &ItemEntity) -> mod_api::SweptEntity {
    mod_api::SweptEntity::new(
        item.position,
        item.previous,
        item.velocity,
        false,
        false,
        item.fall_distance,
        false,
    )
}

/// The item's view of the shared inside walk: its box, its life, the batch's
/// blocks, and the part's contact, fired mid-walk over a lent level. An item
/// has no per-block vanilla arms of its own in the walk: its fire, lava and
/// cactus contacts are its own tick's (`ItemEntity::environment_tick`), kept
/// where they were.
pub(in crate::game) struct ItemInside<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) item: &'a mut ItemEntity,
}

impl horizon_client::block_contact::InsideWalk for ItemInside<'_, '_> {
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.item.bounds();
        let d = at.subtract(self.item.position);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        !self.item.destroyed
    }
    fn block(&self, at: horizon_core::position::BlockPos) -> horizon_world::registry::BlockStateId {
        self.game.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: horizon_core::position::BlockPos,
    ) -> horizon_client::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the item: the whole block but
        // for powder snow falling fast, the filled cauldrons, tripwires and
        // end portals.
        match self.game.pack.assets.registry.state(state) {
            Some(definition) => horizon_client::block_contact::entity_inside_shape(
                &definition.name,
                &definition.properties,
                self.item.fall_distance,
                at,
            ),
            None => horizon_client::block_contact::InsideShape::Full,
        }
    }
    fn entity_inside(
        &mut self,
        at: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        let item = &*self.item;
        self.game.fire_batch_inside(
            horizon_client::block_contact::Contact {
                entity: item.id as i32,
                kind: "minecraft:item",
                state,
                position: at,
            },
            precise,
            effects,
            || item_contact_body(item),
        );
        Ok(())
    }
}

/// The projectile's view of the shared inside walk, the item's shape of it.
pub(in crate::game) struct ProjectileInside<'a, 'g> {
    pub(in crate::game) game: &'a mut Game<'g>,
    pub(in crate::game) shot: &'a mut Projectile,
    fall_distance: f64,
    reset_at: Option<horizon_core::position::BlockPos>,
}

impl horizon_client::block_contact::InsideWalk for ProjectileInside<'_, '_> {
    type Error = ();
    fn bounds_at(&self, at: Vec3) -> Aabb {
        let b = self.shot.bounds();
        let d = at.subtract(self.shot.position);
        Aabb::new(
            b.min_position().add_vector(d),
            b.max_position().add_vector(d),
        )
    }
    fn is_alive(&self) -> bool {
        shot_alive(self.shot)
    }
    fn block(&self, at: horizon_core::position::BlockPos) -> horizon_world::registry::BlockStateId {
        self.game.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        self.game.pack.assets.registry.state(state).is_none_or(|d| {
            matches!(
                d.name.as_str(),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        })
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: horizon_core::position::BlockPos,
    ) -> horizon_client::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the projectile: the whole
        // block but for powder snow falling fast, the filled cauldrons,
        // tripwires and end portals.
        match self.game.pack.assets.registry.state(state) {
            Some(definition) => horizon_client::block_contact::entity_inside_shape(
                &definition.name,
                &definition.properties,
                self.fall_distance,
                at,
            ),
            None => horizon_client::block_contact::InsideShape::Full,
        }
    }
    fn entity_inside(
        &mut self,
        at: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
    ) -> std::result::Result<(), ()> {
        // Honey and inside bubble columns reset immediately in their own
        // entityInside call, before the part on that block and later contacts.
        if self.reset_at == Some(at) {
            self.fall_distance = 0.0;
        }
        let shot = &*self.shot;
        self.game.fire_batch_inside(
            horizon_client::block_contact::Contact {
                entity: shot.id as i32,
                kind: shot.entity_type(),
                state,
                position: at,
            },
            precise,
            effects,
            || {
                mod_api::SweptEntity::new(
                    shot.position,
                    shot.previous,
                    shot.velocity,
                    false,
                    false,
                    self.fall_distance,
                    false,
                )
            },
        );
        Ok(())
    }
}

/// One `ItemEntity.tick`, with the fluid push and the bubble column decided by
/// the `Entity` defaults every kind shares: fluids, move, column, settle,
/// fluids again. Returns false when the item should be removed. A server's tick
/// runs the halves itself, with the landing's `Block.fallOn` between them.
impl Game<'_> {
    /// Tick an item owned by the caller. The results are ordinary survival,
    /// explicit consumption by a block-contact handler, and the fall it landed
    /// with on a server (its block's `fallOn` is the caller's). `escape_speed`:
    /// the item is inside a block and moves without physics this tick, pushed
    /// out at this speed.
    /// The item's `Entity.checkInsideBlocks`, run at its batch with the part's
    /// contact fired mid-walk: the shared sweep over the item's move, the staged
    /// fire over a lent level (as `item_fall_on` lends one), and the flush of
    /// the queued writes into this item, its own tick. Nothing runs without a
    /// listening part: one `any_inside` test is the whole cost.
    pub(in crate::game) fn sweep_item_inside(&mut self, item: &mut ItemEntity) {
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.any_inside)())
        {
            return;
        }
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ItemInside { game: self, item };
        let movement = horizon_world::entity_move::MovementRecord {
            from: inside.item.previous,
            to: inside.item.position,
            original: None,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let _ = horizon_client::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ItemInside { game, item } = inside;
        // `applyAndClear`: the writes apply in the collector's order, in this
        // item's tick, until it is destroyed.
        for planned in effects.take_planned() {
            if item.destroyed {
                break;
            }
            if let mod_api::PlannedInside::Write(write) = planned {
                game.apply_item_write(item, write);
            }
        }
    }

    /// A typed entity write an `entity_inside` part queued for an item, applied
    /// in its own tick. An item takes no effects and keeps no stuck multiplier
    /// (its tick's friction reads none): `StuckIn` scales the movement once,
    /// `AddEffect` is skipped, as vanilla's items keep no effect list.
    fn apply_item_write(&mut self, item: &mut ItemEntity, write: mod_api::EntityWrite) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                item.velocity = item.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => item.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                item.velocity = Vec3::new(
                    item.velocity.x * v[0],
                    item.velocity.y * v[1],
                    item.velocity.z * v[2],
                );
            }
            mod_api::EntityWrite::Hurt { amount, .. } => {
                item.take_damage(amount);
            }
            mod_api::EntityWrite::ResetFallDistance => item.fall_distance = 0.0,
            mod_api::EntityWrite::SetFireTicks(ticks) => item.fire_ticks = ticks,
            mod_api::EntityWrite::AddEffect { .. } => {}
        }
    }

    /// The projectile's `Entity.checkInsideBlocks`, the same batch sweep the
    /// item's is: the shared walk over its move, the staged fire over a lent
    /// level, and the flush into this projectile's own tick.
    pub(in crate::game) fn sweep_projectile_inside(&mut self, shot: &mut Projectile) {
        let fall = shot.take_block_contact_fall_distances().unwrap_or(
            horizon_client::projectiles::ProjectileContactFall {
                before: shot.fall_distance,
                after_reset: 0.0,
                reset_at: None,
            },
        );
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.any_inside)())
        {
            return;
        }
        let mut effects = mod_api::InsideEffects::default();
        let mut inside = ProjectileInside {
            game: self,
            shot,
            fall_distance: fall.before,
            reset_at: fall.reset_at,
        };
        let movement = horizon_world::entity_move::MovementRecord {
            from: inside.shot.previous,
            to: inside.shot.position,
            original: None,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let _ = horizon_client::block_contact::sweep_movements(
            &mut inside,
            &[movement],
            &mut visited,
            &mut effects,
        );
        let ProjectileInside { game, shot, .. } = inside;
        for planned in effects.take_planned() {
            if !shot_alive(shot) {
                break;
            }
            if let mod_api::PlannedInside::Write(write) = planned {
                game.apply_projectile_write(shot, write, fall.after_reset);
            }
        }
    }

    /// A typed entity write for a projectile, applied in its own tick. A
    /// projectile takes no effects, no damage table and keeps no stuck
    /// multiplier: `Hurt` and `AddEffect` are skipped, `StuckIn` scales the
    /// movement once, as vanilla's projectiles keep none of the three.
    fn apply_projectile_write(
        &mut self,
        shot: &mut Projectile,
        write: mod_api::EntityWrite,
        fall_distance_after_reset: f64,
    ) {
        let triple = |v: [f64; 3]| Vec3::new(v[0], v[1], v[2]);
        match write {
            mod_api::EntityWrite::Push(v) => {
                shot.velocity = shot.velocity.add_vector(triple(v));
            }
            mod_api::EntityWrite::SetMovement(v) => shot.velocity = triple(v),
            mod_api::EntityWrite::StuckIn(v) => {
                shot.velocity = Vec3::new(
                    shot.velocity.x * v[0],
                    shot.velocity.y * v[1],
                    shot.velocity.z * v[2],
                );
            }
            mod_api::EntityWrite::ResetFallDistance => {
                shot.fall_distance = fall_distance_after_reset
            }
            mod_api::EntityWrite::SetFireTicks(ticks) => shot.fire_ticks = ticks,
            mod_api::EntityWrite::Hurt { .. } | mod_api::EntityWrite::AddEffect { .. } => {}
        }
    }

    /// An `entity_inside` part's contact for a kind the batch ticks, fired
    /// mid-walk over a lent level, the whole callback staged: only an answering
    /// callback's writes join the walk, and a panic there is contained, leaving
    /// the batch's rows and the level as they were. The level is lent and given
    /// back per contact, as `item_fall_on` lends its own (arismoko/horizon#2194's carrier
    /// discipline).
    pub(in crate::game) fn fire_batch_inside(
        &mut self,
        contact: horizon_client::block_contact::Contact<'_>,
        precise: bool,
        effects: &mut mod_api::InsideEffects,
        swept: impl FnOnce() -> mod_api::SweptEntity,
    ) {
        let Some(dimension) = horizon_client::block_contact::current_level() else {
            return;
        };
        if !horizon_client::block_contact::HOOKS
            .get()
            .is_some_and(|hooks| (hooks.inside_listens)(contact.state))
        {
            return;
        }
        let mut staged = mod_api::InsideEffects::default();
        let mut writes = Vec::new();
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        let mut level = horizon_client::health::DamageLevel::lent(
            &self.world,
            &self.pack.assets.registry,
            &mut lent,
            Some(world_items!(self)),
            Some(&self.pack.block_registries),
            &self.damage_hooks,
        );
        if let Some(hooks) = horizon_client::block_contact::HOOKS.get() {
            (hooks.inside_fire)(
                &mut level,
                dimension,
                contact,
                precise,
                &swept(),
                &mut staged,
                &mut writes,
            );
        }
        lent.give_back(&mut self.world);
        effects.absorb_step(staged);
        horizon_client::block_contact::inside_written(contact.state, contact.position, writes);
    }

    /// `Block.stepOn` before `checkInsideBlocks`. The batch has lifted the item's
    /// row, so use the moving body directly, just as the inside walk does.
    /// Returns true if the step destroyed the item.
    fn item_step_parts(&mut self, item: &mut ItemEntity, client: bool) -> bool {
        use horizon_client::block_contact::{Contact, in_client_level, step_parts};
        let position = horizon_client::entities::body_on_pos(
            &self.world,
            self.res.facts(),
            Some(self.world_movement()),
            item.position,
            item.support.supporting_block,
            0.2,
        );
        let state = self.world.block(position.x, position.y, position.z);
        let contact = Contact {
            entity: item.id as i32,
            kind: "minecraft:item",
            state,
            position,
        };
        let parts = || {
            step_parts(&self.loop_context, contact, || {
                (item_contact_body(item), item.stuck)
            })
        };
        let step = if client {
            in_client_level(self.dim.id(), parts)
        } else {
            parts()
        };
        let Some(step) = step else { return false };
        item.velocity = step.velocity;
        item.stuck = step.stuck;
        if step.damage > 0.0 {
            use horizon_client::health::{HurtSource, Hurting};
            let source = HurtSource {
                damage_type: "minecraft:generic",
                causing: 0,
                direct: 0,
                position: None,
            };
            let vanilla = self.saved_refuses_damage(item.id, source.damage_type, false);
            if crate::game::entity::damage_level_of!(self).invulnerability_check(
                Hurting::Entity(contact.entity, contact.kind, source),
                vanilla,
            ) || self.stack_can_be_hurt_by(&item.stack, source.damage_type) == Some(false)
            {
                return false;
            }
            item.take_damage(step.damage);
            item.needs_sync = true;
            self.item_damage_event(item.position, None);
            return item.destroyed;
        }
        false
    }

    pub(super) fn tick_item_with_block_contacts(
        &mut self,
        item: &mut ItemEntity,
        escape_speed: Option<f32>,
        entity_boxes: &[Aabb],
        client: bool,
        splash: &mut impl FnMut(horizon_client::entities::ItemSplash),
    ) -> (
        bool,
        bool,
        super::ahead::Landed,
        Option<Vec3>,
        Vec<BlockPos>,
    ) {
        let no_physics = escape_speed.is_some();
        let (step, landed) = self
            .item_tables()
            .move_item(item, escape_speed, entity_boxes, splash);
        let landed = landed.filter(|_| !client);
        if !client && let Some((on, distance)) = step.landed() {
            self.item_fall_on(item.id, on, distance);
        }
        // A landing can consume the stack without loot before a step can damage it.
        if let Some(pos) = step.vertical_contact {
            let state = self.world.block(pos.x, pos.y, pos.z);
            let position = item.position;
            let mut discarded = false;
            if crate::game::api_values::block_state::block_listens(
                mod_api::HookId::ItemAfterVerticalCollision,
                state,
            ) {
                let mut stack = Some(item.stack.clone());
                self.native_item_after_vertical_collision(
                    crate::game::native_hooks::ItemAfterVerticalCollisionCall {
                        dimension: self.dim.id(),
                        client,
                        entity: item.id,
                        state,
                        block_pos: [pos.x, pos.y, pos.z],
                        item_pos: [position.x, position.y, position.z],
                        stack: &mut stack,
                        discard: &mut discarded,
                    },
                );
                match stack {
                    Some(stack) => item.stack = stack,
                    None => discarded = true,
                }
            }
            if discarded || item.stack.count == 0 {
                return (false, true, landed, step.original_movement(), Vec::new());
            }
        }
        if !no_physics
            && item.on_ground
            && !item.destroyed
            && mod_api::__private::has_scoped_hook(mod_api::HookId::StepOn)
            && self.item_step_parts(item, client)
        {
            return (false, true, landed, step.original_movement(), Vec::new());
        }
        if !client {
            // `Entity.applyEffectsFromBlocks`' checkInsideBlocks, at the batch.
            self.sweep_item_inside(item);
            if item.destroyed {
                return (false, true, landed, step.original_movement(), Vec::new());
            }
        }
        let mut bubble_surfaces = Vec::new();
        let alive =
            self.item_tables()
                .settle_item(item, no_physics, step, splash, &mut bubble_surfaces);
        (
            alive,
            false,
            landed,
            step.original_movement(),
            bubble_surfaces,
        )
    }
}
