// Thrown splash/lingering potion physics, rendering, and splash impact handling.

/// The player (not one of `skip`, the thrower and who rides with them before
/// it has left them) whose box, grown by `margin` (`ProjectileUtil.computeMargin`),
/// holds `p` (`Projectile.canHitEntity`).
fn thrown_player_at<'a>(
    players: &'a [(Who, Aabb)],
    skip: &[Who],
    p: Vec3,
    margin: f64,
) -> Option<&'a (Who, Aabb)> {
    players.iter().find(|(who, b)| {
        !skip.contains(who) && b.inflate(Vec3::new(margin, margin, margin)).contains(p)
    })
}
/// `ProjectileUtil.computeMargin`: how far the pick box is grown at `age`.
fn thrown_margin(age: u32) -> f64 {
    ((f64::from(age) - 2.0) / 20.0).clamp(0.0, 0.3)
}
/// `Projectile.isOutsideOwnerCollisionRange` (`checkLeftOwner`): none of the
/// boxes of the thrower's vehicle tree (`owner.getRootVehicle().getSelfAndPassengers()`,
/// here `ridden`) is within a block of the potion's (0.25 wide) grown by its
/// motion; true too when there is no thrower (`ridden` empty).
pub(super) fn thrown_left_owner(ridden: &[Aabb], position: Vec3, velocity: Vec3) -> bool {
    let h = 0.125;
    let reach = Aabb::new(
        Vec3::new(position.x - h, position.y, position.z - h),
        Vec3::new(position.x + h, position.y + 2.0 * h, position.z + h),
    )
    .expand_towards(velocity)
    .inflate(Vec3::new(1.0, 1.0, 1.0));
    !ridden.iter().any(|b| b.intersects(reach))
}

/// A mob's effect ids carry the `minecraft:` namespace; a mod's has its own.
/// `ThrownSplashPotion.onHitAsPotion`'s `new MobEffectInstance(effect, duration,
/// amplifier, ambient, visible)` for a timed effect: the instance's ambient and
/// particle flags at the splash's duration, the icon shown exactly when the
/// particles are.
fn splash_instance(e: &EffectInstance, duration: i32) -> EffectInstance {
    EffectInstance {
        duration,
        hidden: None,
        client_blend: (false, false),
        ..e.clone()
    }
    .with_flags(e.ambient, e.visible)
}

/// `ThrownSplashPotion.onHitAsPotion`: the squared distance from the potion's
/// box at the hit point to an entity's box grown by the hit margin
/// (`ProjectileUtil.computeMargin`), for entities that meet the potion's box
/// grown by (4, 2, 4); none when it is 16 or more.
/// The potion's box at `at`.
fn splash_box(at: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
        Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
    )
}
/// The area a splash at `at` reaches (`getBoundingBox().inflate(4, 2, 4)`): a box that does not meet it is not hit.
fn splash_area(at: Vec3) -> Aabb {
    splash_box(at).inflate(Vec3::new(4.0, 2.0, 4.0))
}
fn splash_distance_sqr(at: Vec3, age: u32, bounds: Aabb) -> Option<f64> {
    let potion = splash_box(at);
    if !splash_area(at).intersects(bounds) {
        return None;
    }
    let margin = ((f64::from(age) - 2.0) / 20.0).clamp(0.0, 0.3);
    let d2 = potion.distance_squared_to_box(bounds.inflate(Vec3::new(margin, margin, margin)));
    (d2 < 16.0).then_some(d2)
}

/// A splash potion, lingering potion or experience bottle about to fly (the
/// player's throws and dispensers both make one): `ThrownSplashPotion`,
/// `ThrownLingeringPotion` or `ThrownExperienceBottle`, which
/// `level.addFreshEntity` makes a level entity like a summoned one, so
/// selectors and `/data` find it (#13201).
pub(super) fn thrown_projectile(stack: ItemStack, position: Vec3, by_player: bool) -> Projectile {
    // `ThrownExperienceBottle(level, owner, stack)` keeps the stack it was
    // thrown as (`ThrowableItemProjectile.setItem`); a potion keeps its in
    // its kind.
    let carried = stack.clone();
    let kind = match &*stack.item {
        "minecraft:experience_bottle" => ProjectileKind::ExperienceBottle,
        item => {
            let lingering = item == "minecraft:lingering_potion";
            ProjectileKind::Potion(Box::new(stack), lingering)
        }
    };
    let mut p = Projectile::new(kind, position, by_player.then_some(Who::Player));
    if matches!(p.kind, ProjectileKind::ExperienceBottle) {
        p.set_thrown_stack(&carried);
    }
    p
}

impl Game<'_> {
    /// The players a thrown potion can hit (`Projectile.canHitEntity`): the
    /// host and the guests, but not a spectator or a dead one.
    fn thrown_player_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets = Vec::new();
        if let Some(p) = self.player_view()
            && p.alive
            && !self.spectator()
        {
            targets.push((Who::Player, p.bounds));
        }
        targets.extend(self.lan_projectile_targets());
        targets
    }
    /// The owner's vehicle tree as `Projectile` sees it
    /// (`owner.getRootVehicle().getSelfAndPassengers()`): the root vehicle,
    /// everyone riding it directly or further up, and the boxes of all of
    /// them. Until the projectile has left it, none can be hit
    /// (`canHitEntity`: `isPartOfSameEntityGraph`) and any one near keeps it
    /// from leaving (`isOutsideOwnerCollisionRange`).
    pub(super) fn thrown_ridden(
        &self,
        owner: Option<Who>,
        targets: &[(Who, Aabb)],
    ) -> (Vec<Who>, Vec<Aabb>) {
        let Some(owner) = owner else {
            return (Vec::new(), Vec::new());
        };
        let guest = |id: u32| {
            let host = self.lan.as_ref()?;
            host.hub.guests.find_entity(id as i32, |_| true)
        };
        // `Entity.getRootVehicle`; a broken loop of links stops where it repeats.
        let mut root = owner;
        let mut climbed = Vec::new();
        while let Some(vehicle) = match root {
            Who::Player => self.riding,
            Who::Mob(id) => match guest(id) {
                Some(g) => g.vehicle,
                None => self.passenger_object_vehicle(id),
            },
        } && !climbed.contains(&vehicle)
        {
            climbed.push(vehicle);
            root = Who::Mob(vehicle);
        }
        let mut tree = vec![root];
        let mut next = 0;
        while let Some(&member) = tree.get(next) {
            next += 1;
            // Nobody rides a player.
            let Who::Mob(vehicle) = member else { continue };
            for (_, id, player) in self.seated_passengers(vehicle) {
                let rider = if player && id == self.lan_acting_entity.unwrap_or(0) {
                    Who::Player
                } else {
                    Who::Mob(id)
                };
                if !tree.contains(&rider) {
                    tree.push(rider);
                }
            }
            // Boats, carts and stands that ride it are only in its slots.
            for slot in self.ordered_passenger_slots(vehicle) {
                if let super::persist::PassengerSlot::Live(id) = slot
                    && !tree.contains(&Who::Mob(id))
                {
                    tree.push(Who::Mob(id));
                }
            }
        }
        // The owner itself, should the links not lead back to it.
        if !tree.contains(&owner) {
            tree.push(owner);
        }
        let boxes = tree
            .iter()
            .filter_map(|member| {
                let listed = targets.iter().find(|(who, _)| who == member);
                listed.map(|(_, b)| *b).or_else(|| match *member {
                    Who::Player => self.player_view().map(|p| p.bounds),
                    // A boat or a cart, or a mob out of the targets' reach.
                    Who::Mob(id) => match guest(id) {
                        Some(g) => Some(g.bounds()),
                        None => self.selector_target_bounds(self.level_entity(id as i32)?),
                    },
                })
            })
            .collect();
        (tree, boxes)
    }
    /// `ThrowableProjectile.tick` for the potions in flight: the motion, then
    /// the first block, mob or player the step meets
    /// (`ProjectileUtil.getHitResultOnMoveVector`), where the potion splashes
    /// (`Projectile.onHit`). Its thrower is not met until it has left them
    /// (`Projectile.leftOwner`, checked before the move like `Projectile.tick`),
    /// nor anything else in their vehicle tree.
    fn tick_thrown_potions(&mut self) {
        let mut thrown = std::mem::take(&mut self.potions.thrown);
        let players = if thrown.is_empty() {
            Vec::new()
        } else {
            self.thrown_player_targets()
        };
        let mut landed = Vec::new();
        let mut deflected: Vec<u32> = Vec::new();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        thrown.retain_mut(|t| {
            if !ticking(t.position.x.floor() as i32, t.position.z.floor() as i32) {
                t.previous = t.position;
                return true;
            }
            t.age += 1;
            if t.age == 1 {
                self.thrown_first_tick_bubble_column(t);
            }
            // Projectile.tick: whether it has left its thrower's vehicle tree,
            // before it moves.
            let owner = self.shooter_who(t.thrower, t.guest);
            let (ridden, boxes) = self.thrown_ridden(owner, &players);
            if !t.left_owner {
                t.left_owner = thrown_left_owner(&boxes, t.position, t.velocity);
            }
            let skip: &[Who] = if t.left_owner { &[] } else { &ridden };
            t.previous = t.position;
            self.thrown_potion_motion(t);
            let next = Vec3::new(
                t.position.x + t.velocity.x,
                t.position.y + t.velocity.y,
                t.position.z + t.velocity.z,
            );
            // Hit a block along the step (sampled), a mob, a player, or fell out
            // of the world.
            let margin = thrown_margin(t.age);
            let steps = 4;
            let mut hit = None;
            let mut deflect_stop = false;
            for i in 1..=steps {
                let f = f64::from(i) / f64::from(steps);
                let p = Vec3::new(
                    t.position.x + t.velocity.x * f,
                    t.position.y + t.velocity.y * f,
                    t.position.z + t.velocity.z * f,
                );
                let state =
                    self.world
                        .block(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                let mob = self.mobs.iter().find(|m| {
                    let (lo, hi) = (m.bounds().min_position(), m.bounds().max_position());
                    m.alive()
                        && (t.left_owner || !ridden.contains(&Who::Mob(m.id)))
                        && p.x > lo.x - 0.125
                        && p.x < hi.x + 0.125
                        && p.z > lo.z - 0.125
                        && p.z < hi.z + 0.125
                        && p.y >= lo.y
                        && p.y <= hi.y
                });
                // A player (`canHitEntity`: not the thrower before it has left
                // them), the box grown by the 0.3 pick margin.
                let player = thrown_player_at(&players, skip, p, margin);
                if self.res.facts().get(state).full_collision || mob.is_some() || player.is_some() {
                    // Projectile.hitTargetOrDeflectSelf: a breeze's deflection
                    // (`Breeze.deflection`) turns the potion back at half
                    // speed instead of `onHit`, and it flies on.
                    if let Some(m) = mob
                        && m.species() == horizon_client::mobs::Species::Breeze
                    {
                        if t.last_deflected_by != Some(m.id) {
                            // ProjectileDeflection.REVERSE.
                            let _ = t.random.next_float();
                            t.velocity = Vec3::new(
                                t.velocity.x * -0.5,
                                t.velocity.y * -0.5,
                                t.velocity.z * -0.5,
                            );
                            t.last_deflected_by = Some(m.id);
                            deflected.push(m.id);
                        }
                        // ThrowableProjectile.tick: `setPos(hitResult.getLocation())`
                        // before the deflection, so it does not step on past the
                        // breeze this tick.
                        t.position = p;
                        deflect_stop = true;
                        break;
                    }
                    // A block hit has the face it came in by
                    // (`onHitBlock`); an entity hit has none.
                    let block = (mob.is_none() && player.is_none())
                        .then(|| thrown_block_hit(t.position, p, t.velocity));
                    let at = mob.map(|m| m.position).or_else(|| {
                        player.map(|(_, b)| {
                            let c = b.center();
                            Vec3::new(c.x, b.min(Axis::Y), c.z)
                        })
                    });
                    hit = Some((p, at, block));
                    break;
                }
            }
            if let Some((p, mob, block)) = hit {
                landed.push((
                    t.id,
                    t.stack.clone(),
                    p,
                    mob,
                    block,
                    t.age,
                    t.owner.clone(),
                    t.guest,
                    self.entity_silent(t.id),
                    t.velocity,
                ));
                return false;
            }
            if deflect_stop {
                return t.age < 1200 && t.position.y >= self.world.below_world_y();
            }
            t.position = next;
            let bounds = Aabb::new(
                next.add_vector(Vec3::new(-0.125, 0.0, -0.125)),
                next.add_vector(Vec3::new(0.125, 0.25, 0.125)),
            );
            self.entity_powder_snow_particles(t.previous, next, bounds, t.velocity, false);
            t.age < 1200 && t.position.y >= self.world.below_world_y()
        });
        self.potions.thrown = thrown;
        for id in deflected {
            if let Some(index) = self.mobs.iter().position(|m| m.id == id) {
                self.play_mob_bound_sound(
                    index,
                    "minecraft:entity.breeze.deflect",
                    5,
                    1.0,
                    1.0,
                    false,
                );
            }
        }
        for (id, stack, at, mob, block, age, owner, guest, silent, motion) in landed {
            // Projectile.onHit (super.onHit of AbstractThrownPotion): a block
            // is heard at its centre, an entity at the hit.
            let heard = if mob.is_some() {
                [at.x, at.y, at.z]
            } else {
                [at.x.floor() + 0.5, at.y.floor() + 0.5, at.z.floor() + 0.5]
            };
            let thrower = owner.is_some().then_some(Who::Player);
            self.projectile_landed_by(id, thrower, guest, heard);
            let item = stack.item.to_string();
            // A potion a dispenser threw has nobody to name.
            let owner = PotionOwner {
                player: owner.is_some(),
                name: owner,
                attacker: None,
                guest,
                entity: thrower
                    .and_then(|_| self.player_entity_id_by_connection(guest))
                    .unwrap_or(0),
            };
            self.splash(&stack, at, mob, block, age, &owner, silent, motion);
            if item != "minecraft:experience_bottle" {
                self.native_potion_splash(&item, [at.x, at.y, at.z]);
            }
        }
    }
    /// `ThrowableProjectile.handleFirstTickBubbleColumn`: a potion that
    /// spawns inside a bubble column is pushed by every column block in its
    /// box (0.25 wide, 0.25 high) on its first tick, before gravity and
    /// inertia and before the tick's left-owner check. A projectile's pushes
    /// are not clamped (`Projectile.onInsideBubbleColumn` /
    /// `onAboveBubbleColumn`).
    fn thrown_first_tick_bubble_column(&mut self, t: &mut ThrownPotion) {
        let at = t.position;
        let mut surfaces = Vec::new();
        for x in (at.x - 0.125).floor() as i32..=(at.x + 0.125).floor() as i32 {
            for y in at.y.floor() as i32..=(at.y + 0.25).floor() as i32 {
                for z in (at.z - 0.125).floor() as i32..=(at.z + 0.125).floor() as i32 {
                    if let Some(column) = horizon_client::motion::bubble_column_at(
                        &self.world,
                        &self.pack.assets.registry,
                        self.res.facts(),
                        self.collision,
                        horizon_core::position::BlockPos::new(x, y, z),
                    ) {
                        if column.surface {
                            // `Projectile.onAboveBubbleColumn` also sends
                            // the column's splash/bubble particles.
                            surfaces.push(horizon_core::position::BlockPos::new(x, y, z));
                        }
                        t.velocity.y += match (column.drag, column.surface) {
                            (true, _) => -0.03,
                            (false, true) => 0.1,
                            (false, false) => 0.06,
                        };
                    }
                }
            }
        }
        for pos in surfaces {
            self.bubble_column_particles(pos);
        }
    }
    /// `ThrowableProjectile.tick`'s `applyGravity` and `applyInertia`, which
    /// come before the move: gravity 0.05 (0.07 for an experience bottle),
    /// then drag 0.99 (0.8 in water).
    fn thrown_potion_motion(&self, t: &mut ThrownPotion) {
        let gravity = if t.kind == "minecraft:experience_bottle" {
            0.07
        } else {
            0.05
        };
        let at = t.position;
        let water = self
            .res
            .facts()
            .get(self.world.block(
                at.x.floor() as i32,
                at.y.floor() as i32,
                at.z.floor() as i32,
            ))
            .fluid
            == horizon_client::blocks::Fluid::Water;
        let inertia = if water { 0.8 } else { 0.99 };
        t.velocity = Vec3::new(
            t.velocity.x * inertia,
            (t.velocity.y - gravity) * inertia,
            t.velocity.z * inertia,
        );
    }
    /// `ThrowableProjectile.tick` on a server's client: it falls and moves
    /// by itself between the server's updates and stops at a block; only
    /// the server breaks it.
    pub(super) fn step_remote_thrown(&mut self) {
        let mut thrown = std::mem::take(&mut self.potions.thrown);
        for t in &mut thrown {
            t.previous = t.position;
            t.age += 1;
            if t.age == 1 {
                self.thrown_first_tick_bubble_column(t);
            }
            self.thrown_potion_motion(t);
            let next = Vec3::new(
                t.position.x + t.velocity.x,
                t.position.y + t.velocity.y,
                t.position.z + t.velocity.z,
            );
            let state = self.world.block(
                next.x.floor() as i32,
                next.y.floor() as i32,
                next.z.floor() as i32,
            );
            if self.res.facts().get(state).full_collision {
                t.velocity = Vec3::ZERO;
            } else {
                t.position = next;
            }
        }
        self.potions.thrown = thrown;
    }
    /// `ThrownItemRenderer` for thrown splash and lingering potions and
    /// experience bottles: the item (GROUND) facing the camera at scale 1,
    /// lit at the light probe (the eye, 0.85 of the 0.25 height).
    pub(super) fn thrown_potion_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&ThrownPotion, &mut Vec<Vertex>) + '_ {
        let orientation = glam::Mat4::from_quat(self.camera_orientation());
        move |t, out| {
            let previous = glam::DVec3::new(t.previous.x, t.previous.y, t.previous.z);
            let position = glam::DVec3::new(t.position.x, t.position.y, t.position.z);
            // ThrowableProjectile.shouldRenderAtSqrDistance: hidden for its
            // first two ticks within 3.5 blocks (not in the thrower's face).
            if t.age < 2 && position.distance_squared(camera) < 12.25 {
                return;
            }
            if !self.standing_entity_in_view(
                camera,
                super::entity_culling::at(t.previous),
                super::entity_culling::at(t.position),
                alpha,
                0.25,
                0.25,
                64.0,
                0.0,
            ) {
                return;
            }
            let p = previous.lerp(position, alpha);
            let light = vertex_light(self.world.light(
                p.x.floor() as i32,
                (p.y + 0.2125).floor() as i32,
                p.z.floor() as i32,
            ));
            self.mark_object_motion(out.len(), t.id);
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(t.id, t.kind, alpha as f32, previous, position)
                    .aged(t.age as f32)
                    .lit(light)
            }) {
                return;
            }
            let owner = owner_at(p.to_array(), 0.0, t.kind);
            let state = self.resolve_item(&t.stack, DisplayContext::Ground, Some(&owner), 0);
            if state.is_empty() {
                return;
            }
            let pose = glam::Mat4::from_translation((p - camera).as_vec3()) * orientation;
            // Frame generation and temporal upscaling follow its own flight; one not yet
            // given an id (0) can't be told apart from another, so it keeps the camera's.
            self.mark_entity(out.len(), t.kind);
            self.submit_item_world(&state, pose, light, out);
        }
    }
    /// `HealOrHarmMobEffect.applyInstantaneousEffect` with a source (a
    /// potion or a cloud): indirectMagic, not plain magic, credited to the
    /// mob or the guest that threw it when there is one. Its harm knocks the player
    /// back from `at`, where the potion landed or the cloud is.
    fn apply_indirect_effect_action(&mut self, a: EffectAction, owner: &PotionOwner, at: Vec3) {
        let a = match a {
            EffectAction::Hurt("minecraft:magic", amount) => {
                let thrower = owner
                    .guest
                    .and_then(|conn| self.lan.as_ref()?.hub.guest(conn));
                if let Some(g) = thrower {
                    // `ServerPlayer.hurtServer`: nothing from a player who may not harm this one.
                    let team = self.score.board.players_team(&g.name);
                    if !self.player_may_harm(self.player_team(), team) {
                        return;
                    }
                }
                let attacker = owner.attacker.or(thrower.map(|g| g.entity_id as u32));
                match (attacker, &owner.name) {
                    (Some(id), Some(name)) => {
                        self.note_named_attacker("minecraft:indirect_magic", id, name.clone())
                    }
                    _ => {
                        let name = owner.name.clone().unwrap_or_else(|| {
                            Text::translate("entity.minecraft.splash_potion", &[])
                        });
                        self.note_direct_entity("minecraft:indirect_magic", name);
                    }
                }
                EffectAction::Hurt("minecraft:indirect_magic", amount)
            }
            a => a,
        };
        // `getOwner` is null once the mob is gone: the difficulty then scales nothing.
        let living_cause = owner.attacker.is_some_and(|id| {
            self.mob_index
                .get(&self.mobs, id)
                .is_some_and(|m| !m.removed)
        });
        if self.apply_effect_action_by(a, owner.entity, living_cause)
            && let Some(p) = self.player.as_mut()
        {
            // `LivingEntity.dealDefaultKnockback`. A thrown potion pushes from where it is, not
            // along its flight (`AbstractThrownPotion.calculateHorizontalHurtKnockbackDirection`).
            let (xd, zd) = (at.x - p.position.x, at.z - p.position.z);
            p.health.indicate_damage(xd, zd, p.yaw);
            let attack = self.current_attack();
            let damage_type = "minecraft:indirect_magic";
            let source = HurtSource {
                damage_type,
                causing: owner.entity,
                direct: attack.projectile_direct(damage_type),
                position: Some(at.components()),
            };
            self.knock_back_player(f64::from(0.4_f32), xd, zd, source, &attack, 0.0);
        }
    }
    /// A splash potion's effects on the player in place, by their distance,
    /// for the stack's `potion_duration_scale`. `ThrownSplashPotion.onHitAsPotion`
    /// finds its targets with `getEntitiesOfClass(LivingEntity.class, aabb)`, which
    /// leaves spectators out (`EntitySelector.NO_SPECTATORS`), and keeps those that
    /// `isAffectedByPotions` (not dead or dying).
    fn splash_on_player(
        &mut self,
        effects: &[EffectInstance],
        at: Vec3,
        age: u32,
        owner: &PotionOwner,
        duration_scale: f64,
    ) {
        if self.spectator() {
            return;
        }
        if let Some(p) = self.player.as_ref()
            && !p.health.dead_or_dying()
        {
            let w = f64::from(p.dimensions.width) / 2.0;
            let bounds = Aabb::new(
                Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
                Vec3::new(
                    p.position.x + w,
                    p.position.y + f64::from(p.dimensions.height),
                    p.position.z + w,
                ),
            );
            if let Some(d2) = splash_distance_sqr(at, age, bounds) {
                let intensity = 1.0 - d2.sqrt() / 4.0;
                for e in effects {
                    let instant = brewing::effect(e.id).is_some_and(|d| d.instant);
                    if instant {
                        if let Some(a) =
                            horizon_client::effects::instant(e.id, e.amplifier, intensity)
                        {
                            self.apply_indirect_effect_action(a, owner, at);
                        }
                    } else {
                        let d = (intensity * f64::from(e.duration) * duration_scale + 0.5) as i32;
                        if d > 20 {
                            self.add_player_effect(splash_instance(e, d));
                        }
                    }
                }
            }
        }
    }
    /// `Projectile.getOwner` of a thrown potion, as [`splash`](Self::splash)
    /// names it: a player's, a mob's (a witch keeps the kill credit), or
    /// nobody's (a dispenser's, a summoned potion's).
    pub(super) fn potion_owner(&self, owner: Option<Who>, guest: Option<u32>) -> PotionOwner {
        match owner {
            Some(Who::Player) => {
                // `guest` is the projectile's recorded thrower: a hit can
                // land in the victim's turn, where the acting player is the
                // victim, not the thrower the splash must name and credit.
                let (name, guest) = match guest {
                    Some(conn) => (
                        self.player_attacker(Some(conn)).map(|(_, text)| text),
                        Some(conn),
                    ),
                    // The host's potion in a guest victim's turn: name the host.
                    None if self.lan_acting.is_some() => {
                        let host = self.options.player_name();
                        let text = match self.score.board.players_team(&host) {
                            Some(team) => team.formatted_name(Text::literal(&host)),
                            None => Text::literal(&host),
                        };
                        (Some(text), None)
                    }
                    None => (Some(self.player_display_text()), None),
                };
                PotionOwner {
                    name,
                    attacker: None,
                    player: true,
                    guest,
                    entity: self.thrower_entity_id(guest).unwrap_or(0),
                }
            }
            Some(Who::Mob(id)) => PotionOwner {
                name: self.mob_display_name(id),
                attacker: Some(id),
                player: false,
                guest: None,
                entity: id as i32,
            },
            None => PotionOwner::default(),
        }
    }
    /// `AbstractThrownPotion.onHit` with `ThrownSplashPotion.onHitAsPotion`, or
    /// `ThrownLingeringPotion.onHitAsPotion` for a lingering potion, read from
    /// the stack's `potion_contents`; `mob` is where it hit a mob, `hit` the
    /// block and face it hit, `age` its age, `silent` its Silent flag, `motion` its motion as it hit.
    pub(super) fn splash(
        &mut self,
        stack: &ItemStack,
        at: Vec3,
        mob: Option<Vec3>,
        hit: Option<([i32; 3], Direction)>,
        age: u32,
        owner: &PotionOwner,
        silent: bool,
        motion: Vec3,
    ) {
        let block = [at.x, at.y, at.z].map(|v| v.floor() as i32);
        if &*stack.item == "minecraft:experience_bottle" {
            // ThrownExperienceBottle.onHit: the water-coloured splash (level
            // event 2002, its sound 1053) and 3 to 11 experience.
            self.level_event_at(2002, block, 0xFF38_5DC6u32 as i32);
            if !silent {
                self.level_event_at(1053, block, 0);
            }
            let r = &mut self.world.random;
            let value = 3 + r.next_int_bound(5).unwrap_or(0) + r.next_int_bound(5).unwrap_or(0);
            // awardWithDirection: away from the face it hit, or back along
            // its own motion when it hit an entity (#11388).
            let roughly = match hit {
                Some((_, face)) => face.normal().map(f64::from),
                None => [-motion.x, -motion.y, -motion.z],
            };
            self.spawn_orbs_toward([at.x, at.y, at.z], roughly, value as u32);
            self.native_exp_bottle([at.x, at.y, at.z], value as u32);
            return;
        }
        // Projectile.onHit calls onHitBlock first, then the potion's
        // affectEntitiesAround; both read the stack's `potion_contents`.
        if let Some((cell, face)) = hit {
            // `AbstractThrownPotion.douseFire` passes `getOwner()` to the
            // campfire's `douse`, which is where the game event's source is.
            let who = if owner.player {
                Some(Who::Player)
            } else {
                owner.attacker.map(Who::Mob)
            };
            self.potion_hit_block(stack, cell, face, who);
        }
        // Projectile hits already carry the potion's id and NBT. A potion in its
        // own tick has no enclosing attack, so resolve its thrower here.
        let mut attack = if self.combat.attack().projectile_is_potion
            && self.combat.attack().attacker == owner.entity
        {
            self.current_attack()
        } else if owner.entity != 0 {
            self.attack_of(owner.entity)
        } else {
            Default::default()
        };
        attack.projectile_is_potion = true;
        self.affect_entities_around(stack, at, owner.player, &attack);
        let lingering = &*stack.item == "minecraft:lingering_potion";
        // AbstractThrownPotion.onHit: level event 2007 and sound 1054 for a
        // potion with instant effects, 2002 and 1053 otherwise.
        let potion = stack.potion().and_then(brewing::potion);
        let instant = potion.is_some_and(|d| {
            d.effects
                .iter()
                .any(|(id, ..)| brewing::effect(id).is_some_and(|e| e.instant))
        });
        // `PotionContents.getColor`: an explicit `custom_color` wins over the
        // amplifier-weighted mix of the potion's and the stack's custom effects.
        let color = brewing::contents_color(stack);
        self.level_event_at(if instant { 2007 } else { 2002 }, block, color as i32);
        if !silent {
            self.level_event_at(if instant { 1054 } else { 1053 }, block, 0);
        }
        // `PotionContents.hasEffects`: the potion's effects and the stack's
        // custom ones; without either `onHitAsPotion` is not called at all.
        let effects = brewing::contents_instances(stack);
        if effects.is_empty() {
            return;
        }
        if lingering {
            // The cloud sits at the mob it hit (its feet), else the impact;
            // radius 3, wait 10, 600 ticks, shrinking to nothing, with the
            // stack's `potion_contents` and `potion_duration_scale`.
            let at = mob.unwrap_or(at);
            // `ThrownLingeringPotion.onHitAsPotion` sets the cloud's owner to
            // the thrower: kept as its UUID so the save writes it, as the
            // live `owner`/`guest` below resolve from it after a reload.
            let owner_uuid = match owner.who() {
                Some(Who::Mob(id)) => self.save_who_uuid(Who::Mob(id)),
                // `player_uuid_of(None)` is the host's own UUID
                // (`level.player_uuid`); `save_who_uuid(Who::Player)` would
                // write the offline "Player" UUID instead, which no longer
                // resolves to an authenticated host after a reload. The
                // offline fallback stays only for a host with no UUID yet.
                Some(Who::Player) => match owner.guest {
                    Some(conn) => self.player_uuid_of(Some(conn)),
                    None => self
                        .player_uuid_of(None)
                        .or_else(|| self.save_who_uuid(Who::Player)),
                },
                None => None,
            };
            let id = self.take_entity_id();
            self.breath_clouds.push(Breath {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                at: [at.x, at.y, at.z],
                motion: [0.0; 3],
                radius: 3.0,
                age: 0,
                duration: 600,
                from_dragon: false,
                victims: Vec::new(),
                potion: Some(PotionCloud {
                    settings: CloudSettings {
                        duration_scale: stack.potion_duration_scale(),
                        ..CloudSettings::lingering()
                    },
                    effects: brewing::contents_effects(stack),
                    hidden: Vec::new(),
                    ambient: Vec::new(),
                    radius_per_tick: -3.0 / 600.0,
                    color,
                    custom_particle: None,
                    victims: Vec::new(),
                    source: owner.name.clone().unwrap_or_else(|| {
                        Text::translate("entity.minecraft.area_effect_cloud", &[])
                    }),
                    owner: owner.who(),
                    guest: owner.guest,
                    owner_uuid,
                    has_custom_color: stack
                        .data()
                        .is_some_and(|d| d.potion_extra.iter().any(|(k, _)| k == "custom_color")),
                    custom_name: stack.data().and_then(|d| {
                        d.potion_extra
                            .iter()
                            .find(|(k, _)| k == "custom_name")
                            .map(|(_, v)| v.clone())
                    }),
                }),
            });
            return;
        }
        let duration_scale = f64::from(stack.potion_duration_scale());
        // Every player in range (`ThrownSplashPotion.applySplash` over
        // `LivingEntity`s, the players among them): only those whose box meets
        // the potion's box grown by 4, 2, 4 can be reached (`splash_distance_sqr`);
        // a margin on every side covers any difference between a guest row's box and
        // its body's (a move this tick: 2; a pose the row announced before the body
        // took it: both boxes stand on the same feet, so they differ by at most the
        // larger one's reach, `Guest::body_extent`, which a scale or an `entity_size`
        // listener can make more than the standing 1.8), `splash_on_player` tests exactly.
        let largest = self.lan.as_ref().map_or(1.8, |host| {
            host.hub
                .guests
                .iter()
                .fold(1.8_f64, |m, g| m.max(g.body_extent()))
        });
        let margin = 2.0 + (largest - 1.8);
        let reach = splash_area(at).inflate(Vec3::new(margin, margin, margin));
        // Mobs take the instant effects (undead invert healing and harming).
        // Collected before the player pass: a parrot released from a
        // shoulder inside that pass is a new mob and must not be hit by
        // this same splash (vanilla gathers its targets first).
        let undead = &self.stations().enchantments.entity_tags;
        let mut hits = Vec::new();
        for (i, m) in self.mobs.iter().enumerate() {
            if m.alive()
                && let Some(d2) = splash_distance_sqr(at, age, m.bounds())
            {
                let inverted = undead
                    .get("minecraft:inverted_healing_and_harm")
                    .is_some_and(|t| t.contains(&m.kind.id));
                hits.push((i, 1.0 - d2.sqrt() / 4.0, inverted));
            }
        }
        self.for_each_player_meeting(reach, |g| {
            g.with_attack(attack.clone(), |g| {
                g.splash_on_player(&effects, at, age, owner, duration_scale)
            })
        });
        for (i, intensity, inverted) in hits {
            for e in &effects {
                let amp = e.amplifier;
                let harm = match e.id {
                    "instant_damage" => !inverted,
                    "instant_health" => inverted,
                    _ if brewing::effect(e.id).is_some_and(|d| d.instant) => {
                        // `ThrownSplashPotion.applySplash` branches on
                        // `MobEffect.isInstantaneous`, not the effect id:
                        // saturation (which eats for a player only) and a
                        // custom instantaneous effect apply once instead of
                        // landing as a timed effect, and neither does
                        // anything to a mob here.
                        continue;
                    }
                    _ => {
                        // `Potion.applySplash`: timed effects last in
                        // proportion to how close the mob was.
                        let d = (intensity * f64::from(e.duration) * duration_scale + 0.5) as i32;
                        if d > 20
                            && let Some(name) = mob_effect_id(e.id)
                        {
                            let mob = self.mobs[i].id;
                            let new = !self.mobs[i].has_effect(name);
                            self.mobs[i].add_effect_from(name, splash_instance(e, d));
                            // MobEffect.onEffectAdded, as for an arrow's effects.
                            if new
                                && self.mobs[i].has_effect(name)
                                && let Some(sound) = sound_on_added(name)
                            {
                                let p = self.mobs[i].position;
                                self.audio.play(sound, Some([p.x, p.y, p.z]), 1.0, 1.0);
                            }
                            self.mod_effect_added(name, Some(mob as i32), amp, new);
                            self.effect_added_detail(
                                name,
                                Some(mob as i32),
                                amp,
                                d,
                                new,
                                "unknown",
                            );
                        }
                        continue;
                    }
                };
                let m = &mut self.mobs[i];
                if harm && m.species() == horizon_client::mobs::Species::Enderman {
                    // `Enderman.hurtServer` for a thrown potion: only water hurts
                    // (`hurtWithCleanWater`), then `repeatedlyTryToTeleport`, which
                    // the AI step runs and which does nothing while it rides.
                    if m.alive() && !m.extra.passenger {
                        m.extra.counter2 = 64;
                    }
                } else if harm {
                    // HealOrHarmMobEffect.applyInstantaneousEffect: indirectMagic(potion, owner).
                    // Java masks the shift to five bits: amplifier 32 acts as 0.
                    let harm = 6i32.wrapping_shl(amp as u32);
                    let harm = (intensity * f64::from(harm) + 0.5) as i32 as f32;
                    let source = Damage::indirect_magic(owner.who(), [at.x, at.y, at.z]);
                    let id = m.id;
                    let pending = super::mace::swap_dealt_stats(m, (0, 0));
                    let hurt = m.damage_by(
                        crate::game::entity::damage_level_of!(self, &attack),
                        harm,
                        source,
                        "minecraft:splash_potion",
                    );
                    let dealt = super::mace::swap_dealt_stats(m, pending);
                    self.settle_creaking_hurt(id);
                    if hurt
                        && owner.player
                        && let Some(uuid) = self.player_uuid_of(owner.guest)
                    {
                        self.last_hurt_by_player.insert(
                            id,
                            super::combat::PlayerCredit(
                                horizon_client::lan::playerdata::ints_uuid(uuid),
                            ),
                        );
                        // The exact acting player stands in the mob's own
                        // reference too, as `remember_mob_player_credit`
                        // leaves it, so a conversion copies the player, not
                        // a placeholder.
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            m.ai.name_player_hit(uuid);
                        }
                    }
                    // What the mob's Resistance and absorption took goes to the thrower.
                    if owner.player {
                        self.award_shot_stats(owner.guest, dealt);
                    }
                } else {
                    let heal = 4i32.wrapping_shl(amp as u32);
                    m.heal(
                        &self.loop_context,
                        (intensity * f64::from(heal) + 0.5) as i32 as f32,
                    );
                }
            }
        }
    }
}
