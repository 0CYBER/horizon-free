use super::*;

impl Projectile {
    /// The angles along the motion as `Projectile.shoot` sets them:
    /// `(float)(Mth.atan2(..) * Mth.RAD_TO_DEG)`, the table `Mth.atan2` and the
    /// float `180 / pi`, not the exact ones.
    pub(super) fn update_rotation(&mut self) {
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
    pub(super) fn rotate_towards_movement(&mut self, t: f32) {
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
    pub(super) fn is_hurting_projectile(&self) -> bool {
        self.is_fireball()
            || matches!(
                self.kind,
                ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
            )
    }
    /// The kinds whose tick turns them with `Projectile.updateRotation`: a
    /// `ThrowableProjectile` (the thrown kinds and the experience bottle) and
    /// llama spit.
    pub(super) fn turns_with_update_rotation(&self) -> bool {
        self.is_thrown() || self.kind == ProjectileKind::ExperienceBottle
    }
    /// `Projectile.updateRotation`: a fifth of the way (`lerpRotation`) from
    /// the rotation the tick started with toward the motion's direction.
    pub(super) fn turn_towards_movement(&mut self) {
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
    /// AbstractHurtingProjectile.applyInertia, on both server and client.
    pub fn apply_hurting_inertia(&mut self, water: bool) {
        // Vanilla returns float inertia and widens it before scaling double motion.
        let inertia = f64::from(match self.kind {
            // AbstractWindCharge.getInertia and getLiquidInertia.
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge => 1.0_f32,
            // AbstractHurtingProjectile.getLiquidInertia, which a dangerous skull keeps.
            _ if water => 0.8_f32,
            // WitherSkull.getInertia: 0.73 for dangerous skulls in air.
            ProjectileKind::WitherSkull { dangerous: true } => 0.73_f32,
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
    pub(super) fn is_throwable_projectile(&self) -> bool {
        (self.is_thrown() && self.kind != ProjectileKind::LlamaSpit)
            || self.kind == ProjectileKind::ExperienceBottle
    }
    /// `ThrowableProjectile.handleFirstTickBubbleColumn`: a thrown item that
    /// spawns inside a bubble column is pushed by every column block in its box
    /// on its first tick (`findBlocksIn`, the block positions of both corners),
    /// before it has moved through anything.
    pub(super) fn first_tick_bubble_column(&mut self, w: &impl ProjectileWorld) {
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
    pub(super) fn bubble_column_push(&mut self, drag: bool, surface: bool, at: [i32; 3]) {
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
        let _ = self.sweep_inside_blocks(from, column, honey, |_, _, _, _| false, columns);
    }

    /// [`bubble_columns_since`](Self::bubble_columns_since) with `stuck_in`
    /// telling the blocks that hold the projectile, from the fall it has left.
    pub fn sweep_inside_blocks(
        &mut self,
        from: Vec3,
        column: impl Fn([i32; 3]) -> Option<(bool, bool)>,
        honey: impl Fn([i32; 3]) -> bool,
        stuck_in: impl Fn(BlockPos, f64, Aabb, Vec3) -> bool,
        columns: bool,
    ) -> Option<BlockPos> {
        let to = self.position;
        let eps = f64::from(1.0e-5_f32);
        let deflated = self.bounds().deflate(Vec3::new(eps, eps, eps));
        let far = from.distance_squared(to) > 0.999_990_000_000_252_6f64 * 0.999_990_000_000_252_6;
        let mut reset_at = None;
        // Each block once, in the sweep's order.
        let movement = to.subtract(from);
        let start = self.bounds().move_by(from.subtract(to));
        for p in swept_cells(from, to, deflated) {
            if stuck_in(p, self.fall_distance, start, movement) {
                // Entity.makeStuckInBlock starts with resetFallDistance.
                reset_at.get_or_insert(p);
                self.fall_distance = 0.0;
                if let Some(arrow) = self.arrow.as_mut() {
                    arrow.fall_distance = 0.0;
                }
                continue;
            }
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
    pub(super) fn tick_with(
        &mut self,
        w: &impl ProjectileWorld,
        impact: bool,
        client_side: bool,
    ) -> (bool, Hit) {
        self.fire_destroyed = false;
        self.put_out = Default::default();
        self.hit_border = false;
        self.lava_destroyed = false;
        self.height_removed = false;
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
            let reset_at = self.sweep_inside_blocks(
                from,
                |p| w.bubble_column(p),
                |p| w.honey(p),
                |p, fall, start, movement| w.stuck_in(p, fall, start, movement),
                true,
            );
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
    pub(super) fn update_fall_distance(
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
    pub(super) fn stuck_tick(&mut self, w: &impl ProjectileWorld, from: Vec3) {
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
    pub(super) fn tick_shoot_event(&mut self) {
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
    pub(super) fn hit_margin(&self) -> f64 {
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
    pub(super) fn target_allowed(&self, who: Who) -> bool {
        self.can_hit_entity(who, |_, _| true)
    }
    pub(super) fn tick_inner(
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
            // `AbstractHurtingProjectile.killIfTooHigh`: large fireballs,
            // wither skulls and wind charges override `killFromHeight` and
            // explode; small and dragon fireballs simply disappear.
            if w.above_world_top(self.position.y) {
                let hit = matches!(
                    self.kind,
                    ProjectileKind::LargeFireball { .. }
                        | ProjectileKind::WitherSkull { .. }
                        | ProjectileKind::WindCharge
                        | ProjectileKind::BreezeWindCharge
                )
                .then_some(Hit::Block {
                    pos: [0; 3],
                    at: self.position,
                    face: [0; 3],
                })
                .unwrap_or(Hit::None);
                self.height_removed = true;
                return (false, hit);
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
        let (block, hit_border) = w.clip_falling(from, to, self.fall_distance);
        self.hit_border = hit_border;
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
