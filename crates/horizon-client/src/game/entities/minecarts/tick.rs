/// The cart grid holds while the list is as it was at `since`: a cart moved, added or removed
/// since is seen by the next query.
fn forget_written_carts<const DIRECT: bool>(
    index: &mut CartIndex,
    carts: &horizon_client::join_seq::JoinList<Minecart, DIRECT>,
    since: horizon_client::join_seq::ListStamp,
) {
    if carts.stamp() != since {
        index.forget_carts();
    }
}
impl Game<'_> {
    /// Runs `push_from_cart` for the cart being ticked (`c` is a copy of the
    /// stored one, kept at `slot`): the stored cart is replaced by `c` for the
    /// push and `c` takes back what the push changed. The rolled loot stays
    /// with `c`: the stored cart is without it for the whole tick
    /// (`tick_carts_now`), and a mineshaft's chest cart carries its whole roll
    /// as NBT.
    fn push_from_ticked_cart(&mut self, c: &mut Minecart, slot: usize, index: &mut CartIndex) {
        let Some(i) = cart_at(&self.carts, c.id, slot) else {
            return;
        };
        let loot = c.loot.take();
        if !self.store_cart_back(i, c.clone()) {
            return;
        }
        self.push_from_cart(i, index);
        if let Some(i) = cart_at(&self.carts, c.id, i) {
            *c = self.carts[i].clone();
        }
        c.loot = loot;
    }
    /// `AbstractMinecart.tick` for one cart; returns false once it is gone.
    /// `slot` is where the cart is stored (where to look first).
    fn tick_cart(
        &mut self,
        c: &mut Minecart,
        intent: [f64; 2],
        slot: usize,
        index: &mut CartIndex,
    ) -> bool {
        // A player-driven cart reaches this from the rider's turn and skips the cart batch.
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(c, false);
        #[cfg(not(test))]
        let cache_enabled = true;
        #[cfg(test)]
        let cache_enabled = !near_carts::tests_support::NEAR_CARTS_OFF.get();
        if cache_enabled {
            let reach = NEAR_CARTS_REACH;
            let area = c.bounds().inflate(Vec3::new(reach, reach, reach));
            c.near_carts = index.near_snapshot(&self.carts, slot, area).map(Box::new);
        }

        c.tick_count += 1;
        c.last_tick = Some(self.ticks);
        c.previous = c.position;
        c.previous_yaw = c.yaw;
        c.previous_pitch = c.pitch;
        // AbstractMinecart.tick: each counts down only while positive.
        if c.hurt_time > 0 {
            c.hurt_time -= 1;
        }
        if c.damage > 0.0 {
            c.damage -= 1.0;
        }
        // NewMinecartBehavior.tick snaps a newly created cart before gravity.
        if self.minecart_improvements() && c.first_tick {
            let pos = self.rail_block(c.position);
            if let Some(rail) = self.rail(Some(c.id), pos[0], pos[1], pos[2]) {
                c.on_rails = true;
                Self::adjust_cart_to_rails(c, pos, rail.shape);
            } else {
                c.on_rails = false;
            }
        }
        // applyGravity
        c.velocity.y -= c.get_gravity();
        let pos = self.rail_block(c.position);
        if self.minecart_improvements() {
            self.move_along_track_new(c, intent);
        } else if let Some(rail) = self.rail(Some(c.id), pos[0], pos[1], pos[2]) {
            c.on_rails = true;
            self.move_along_track(c, pos, &rail, intent, slot);
            self.note_cart_pass(c, pos);
            if &*rail.name == "minecraft:activator_rail" {
                self.activate_cart(c, rail.powered);
            }
        } else {
            c.on_rails = false;
            self.come_off_track(c);
            c.fire_move_at = Some(c.position);
        }
        // Only the movement above uses the snapshot. Drop it before storing the cart.
        c.near_carts = None;
        c.first_tick = false;
        // The old behavior derives yaw once per tick; the experiment has
        // already recorded each step's yaw and pitch.
        if !self.minecart_improvements() {
            // OldMinecartBehavior.tick: setXRot(0.0F) before the yaw update.
            c.pitch = 0.0;
            let (xd, zd) = (c.previous.x - c.position.x, c.previous.z - c.position.z);
            if xd * xd + zd * zd > 0.001 {
                c.yaw = horizon_core::geometry::trig::atan2_degrees_double(zd, xd);
                if c.flipped {
                    c.yaw += 180.0;
                }
            }
            let diff = (c.yaw - c.previous_yaw + 180.0).rem_euclid(360.0) - 180.0;
            if !(-170.0..170.0).contains(&diff) {
                c.yaw += 180.0;
                c.flipped = !c.flipped;
            }
            c.yaw %= 360.0;
            c.pitch %= 360.0;
        }
        if !self.minecart_improvements() {
            self.cart_block_effects(c, None);
            // OldMinecartBehavior.tick: applyEffectsFromBlocks() once settled.
            let here = c.position;
            self.cart_inside_blocks(c, slot, here, here);
        }
        // OldMinecartBehavior.tick ends with pushAndPickupEntities, before
        // AbstractMinecart.tick's updateFluidInteraction. The experiment
        // instead pushes and picks up after each move (`move_cart`).
        if !self.minecart_improvements() {
            self.push_from_ticked_cart(c, slot, index);
        }
        // AbstractMinecart.tick: updateFluidInteraction, a stream pushes the cart.
        let (water, lava) =
            c.push_by_fluid(&self.world, &self.res.motion().fluids, &self.loop_context);
        c.in_water = water > 0.0;
        c.in_lava = lava > 0.0;
        c.touched_water = false;
        // AbstractMinecart.tick uses the refreshed sample for its own hurt
        // and halving, including on the cart's very first tick.
        if c.in_lava {
            c.fall_distance *= 0.5;
            c.lava_hits += 1;
        }
        // Entity.move: water (WaterFluid.entityInside) and rain put a burning
        // entity out. (Powder snow and a water cauldron do too; not here yet.)
        if self.cart_loaded_on_fire(c.id)
            && (c.in_water || self.in_rain(c.position, c.position.y + HEIGHT))
        {
            self.clear_cart_fire(c.id);
        }
        // Entity.checkInsideBlocks runs once after the cart tick, sweeping every
        // movement through powder snow. PowderSnowBlock uses getKnownMovement,
        // which is getDeltaMovement for a minecart.
        self.entity_powder_snow_particles(c.previous, c.position, c.bounds(), c.velocity, false);
        // Variants.
        match c.kind {
            CartKind::Furnace => {
                if c.fuel > 0 {
                    c.fuel -= 1;
                }
                if c.fuel <= 0 {
                    c.push = Vec3::ZERO;
                }
                if c.fuel > 0 && c.random.next_int_bound(4).unwrap_or(1) == 0 {
                    let at = [c.position.x, c.position.y + 0.8, c.position.z];
                    self.particles.add(
                        &ParticleOptions::simple(ParticleType::LargeSmoke),
                        at,
                        [0.0; 3],
                    );
                }
            }
            CartKind::Tnt => {
                // MinecartTNT.causeFallDamage ran inside the move.
                if let Some(speed_sqr) = c.fall_blast.take() {
                    let ignition = c.ignition.clone();
                    if self.explode_cart(c, speed_sqr, ignition) {
                        return false;
                    }
                }
                // MinecartTNT.tick: the fuse and the collision check are separate.
                if c.fuse > 0 {
                    c.fuse -= 1;
                    let at = [c.position.x, c.position.y + 0.5, c.position.z];
                    self.particles
                        .add(&ParticleOptions::simple(ParticleType::Smoke), at, [0.0; 3]);
                } else if c.fuse == 0 {
                    // explode(horizontalDistanceSqr()): a rising cart's
                    // vertical speed adds nothing.
                    let speed = c.velocity.x * c.velocity.x + c.velocity.z * c.velocity.z;
                    let ignition = c.ignition.clone();
                    if self.explode_cart(c, speed, ignition) {
                        return false;
                    }
                }
                // MinecartTNT.tick reads the delta left after AbstractMinecart.tick
                // (pushes and fluids included). The move zeroed the blocked axes
                // (Entity.restituteMovementAfterCollisions) and no track step puts
                // them back: a head-on stop leaves nothing, a diagonal one keeps
                // the free axis (#11380).
                let speed = c.velocity.horizontal_distance_squared();
                if tnt_ignites_by_collision(c.horizontal_collision, speed) {
                    let ignition = c.ignition.clone();
                    if self.explode_cart(c, speed, ignition) {
                        return false;
                    }
                }
            }
            // MinecartSpawner.tick: `BaseSpawner.serverTick` at the cart's block.
            CartKind::Spawner => {
                if let Some(mut spawner) = c.spawner.take() {
                    let key = (
                        c.position.x.floor() as i32,
                        c.position.y.floor() as i32,
                        c.position.z.floor() as i32,
                    );
                    let _ = self.server_tick_spawner_of(key, &mut spawner, Some(c.id));
                    c.spawner = Some(spawner);
                }
            }
            _ => {}
        }
        true
    }
    /// The cart passes over the rail at `pos`: `minecart_pass`, delivered after its batch.
    fn note_cart_pass(&self, c: &Minecart, pos: [i32; 3]) {
        horizon_client::block_contact::minecart_pass(
            c.id as i32,
            self.world.block(pos[0], pos[1], pos[2]),
            BlockPos::new(pos[0], pos[1], pos[2]),
        );
    }
    /// `activateMinecart` on an activator rail.
    fn activate_cart(&mut self, c: &mut Minecart, powered: bool) {
        match c.kind {
            CartKind::Rideable if powered => {
                // Minecart.activateMinecart: ejectPassengers.
                if self.riding == Some(c.id)
                    && self.native_may_leave(c.id)
                    && self.riding == Some(c.id)
                {
                    self.riding = None;
                }
                for (_, rider, player) in self.seated_passengers(c.id) {
                    if player {
                        continue;
                    }
                    if self.general_row(rider).is_some() {
                        self.stop_general_riding(rider, c.id);
                    } else {
                        self.dismount_cart_mob_at(rider, c);
                    }
                }
                for stand in self.stands_riding(c.id) {
                    self.dismount_stand(stand, Some(c), None);
                }
                if c.hurt_time == 0 {
                    c.hurt_dir = -c.hurt_dir;
                    c.hurt_time = 10;
                    c.damage = 50.0;
                }
            }
            CartKind::Tnt if powered && c.fuse < 0 => self.prime_cart(c, None),
            CartKind::Hopper => c.enabled = !powered,
            // MinecartCommandBlock.activateMinecart: the command runs at most
            // every ACTIVATION_DELAY ticks.
            CartKind::CommandBlock if powered && c.tick_count - c.last_activated >= 4 => {
                c.command_due = true;
                c.last_activated = c.tick_count;
            }
            _ => {}
        }
    }
    /// `MinecartTNT.primeFuse`: fuse 80, then `Level.broadcastEntityEvent`
    /// (`EntityEvent.TNT_PRIME`, 70) and, unless the cart is silent,
    /// `SoundEvents.TNT_PRIMED` on `SoundSource.BLOCKS`. A client that
    /// receives 70 only sets the fuse (`handleEntityEvent`). `source` is the
    /// `DamageSource` lighting the cart (an activator rail and a mod's
    /// `primeFuse` pass none): the first source to carry a causing entity
    /// records it as the cart's ignition, for the blast it makes later.
    pub(super) fn prime_cart(&mut self, c: &mut Minecart, source: Option<CartHit>) {
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
        {
            return;
        }
        c.fuse = 80;
        if c.ignition.is_none()
            && let Some(hit) = source
            && let Some(by) = hit.by
            && let Some(ignition) = self.cart_ignition(by)
        {
            c.ignition = Some(ignition);
        }
        let at = [c.position.x, c.position.y, c.position.z];
        let id = c.id as i32;
        self.lan_entity_event(id, TNT_PRIME_EVENT, at);
        if !self.entity_silent(c.id) {
            self.audio
                .play_on(BLOCKS, "minecraft:entity.tnt.primed", Some(at), 1.0, 1.0);
        }
    }
    /// `MinecartTNT.handleEntityEvent`: event 70 calls `primeFuse`, which on a
    /// client only sets the fuse to 80. The window then counts it down
    /// (`MinecartTNT.tick`) for the smoke, the flash and the swell.
    pub(super) fn remote_tnt_cart_event(&mut self, id: i32, event: i8) {
        if event != TNT_PRIME_EVENT {
            return;
        }
        if let Some(i) = self
            .carts
            .iter()
            .position(|c| c.id == id as u32 && c.kind == CartKind::Tnt)
        {
            self.carts.update(i, |c| c.fuse = 80);
        }
    }
    /// `AbstractMinecart.push` from each player walking into a cart
    /// (`LivingEntity.pushEntities`): the window's player and every server
    /// player (single player's own on its server thread, LAN guests). The
    /// guard is `hasPassenger` on the cart being pushed: a rider pushes
    /// every cart but its own. The quarter push the player
    /// gets back only moves the server's copy of it (`Entity.push` marks
    /// `needsSync`, which `ServerEntity` sends to the other players only),
    /// so no player feels it.
    fn push_carts(&mut self) {
        if self.carts.is_empty() {
            return;
        }
        let cells =
            horizon_client::mobs::seen_grid::SeenGrid::new(self.carts.iter().map(Minecart::bounds));
        // (feet, box, the cart the pusher rides, if any)
        let mut pushers: Vec<(Vec3, Aabb, Option<u32>)> = Vec::new();
        if let Some(p) = self.player.as_ref() {
            pushers.push((p.position, p.bounds(), self.riding));
        }
        if let Some(host) = self.lan.as_ref() {
            // A player no cart is near is not looked at: its box is worked out only for a place a cart's
            // column could meet. The players left out would have found no candidate, so no cart was
            // written for them either.
            #[cfg(test)]
            let prefilter_off = CART_PREFILTER_OFF.get();
            #[cfg(not(test))]
            let prefilter_off = false;
            let carts = self.carts.len();
            let prefilter = !prefilter_off && carts <= CART_PREFILTER_MAX;
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
            {
                if prefilter && !player_may_meet_a_cart(&cells, carts as u32, g.position) {
                    #[cfg(debug_assertions)]
                    {
                        let mut left_out = Vec::new();
                        debug_assert!(
                            cells.candidates(g.bounds(), &mut left_out) && left_out.is_empty(),
                            "a player the prefilter left out has a cart in its columns"
                        );
                    }
                    continue;
                }
                let [x, y, z] = g.position;
                pushers.push((Vec3::new(x, y, z), g.bounds(), g.vehicle));
            }
        }
        let mut near = Vec::new();
        for (feet, bb, vehicle) in pushers {
            if !cells.candidates(bb, &mut near) {
                near.extend(0..self.carts.len() as u32);
            }
            for &k in &near {
                let k = k as usize;
                self.carts.update(k, |c| {
                    // `hasPassenger(pusher)`: a rider never pushes its own cart.
                    if vehicle == Some(c.id) || !bb.intersects(c.bounds()) {
                        return;
                    }
                    let (mut xa, mut za) = (feet.x - c.position.x, feet.z - c.position.z);
                    let dd = xa * xa + za * za;
                    if dd < f64::from(1.0e-4f32) {
                        return;
                    }
                    let d = dd.sqrt();
                    let pow = (1.0 / d).min(1.0);
                    xa = xa / d * pow * f64::from(0.1f32) * 0.5;
                    za = za / d * pow * f64::from(0.1f32) * 0.5;
                    c.velocity.x -= xa;
                    c.velocity.z -= za;
                });
            }
        }
        self.push_carts_from_mobs(&cells);
    }
    /// `AbstractMinecart.push(mob)` from each mob walking into a cart (`LivingEntity.pushEntities`
    /// -> `doPush`): the cart gets the push and the mob a quarter of it back (`Entity.push`, which
    /// needs the mob to be pushable and to carry no one). Bats push nothing (`Bat.pushEntities`),
    /// nor does a mob whose box reaches no cart: its box is worked out only if it may.
    fn push_carts_from_mobs(&mut self, cells: &SeenGrid) {
        let (teams, mut near) = (self.mob_teams(), Vec::new());
        // Every mob, each asked which carts it is near: a mob far from all of them is turned
        // away by a bitmap of the carts' coarse cells, without a lookup or a grid of the mobs.
        let reach = self.vehicle_mob_reach();
        let coarse = reach.map(|_| cells::CartCells::of(self.carts.iter().map(Minecart::bounds)));
        // (mob index, feet, box)
        let pushers: Vec<(usize, Vec3, Aabb)> = (0..self.mobs.len() as u32)
            .into_iter()
            .map(|j| (j as usize, &self.mobs[j as usize]))
            .filter(|(_, m)| {
                // The test that turns most mobs away comes first: it reads only the position.
                reach.is_none_or(|r| {
                    coarse
                        .as_ref()
                        .is_none_or(|c| c.may_meet(r.around(m.position)))
                }) && !m.removed
                    && m.alive()
                    && !m.kind.flags.skip_do_push
                    && m.species() != Species::Bat
                    && reach.is_none_or(|r| self.mob_may_meet_cart(r, m, cells, &mut near))
                    && pushable_by(teams.of(Who::Mob(m.id)), None, true)
            })
            .map(|(j, m)| (j, m.position, m.bounds()))
            .collect();
        drop(teams);
        for (j, feet, bb) in pushers {
            if !cells.candidates(bb, &mut near) {
                near.extend(0..self.carts.len() as u32);
            }
            for &k in &near {
                let k = k as usize;
                self.carts.update(k, |c| {
                    // hasPassenger(mob): a mob in this cart never pushes it.
                    if self.mobs[j].extra.mount == Some(c.id) || !bb.intersects(c.bounds()) {
                        return;
                    }
                    let Some((xa, za)) = cart_push_from(feet, c.position) else {
                        return;
                    };
                    c.velocity.x -= xa;
                    c.velocity.z -= za;
                    let m = &mut self.mobs[j];
                    if m.pushable() && m.rider.is_none() && m.extra.rider.is_none() {
                        m.velocity.x += xa / 4.0;
                        m.velocity.z += za / 4.0;
                        m.needs_sync = true;
                    }
                });
            }
        }
    }
    /// `OldMinecartBehavior.pushAndPickupEntities` for carts, at the end of
    /// cart `i`'s own tick: each other cart in its box (0.2 wider on each
    /// side) gets `push(cart i)`. Running it per cart, after that cart moved
    /// and before the next one does, is what splits stacked carts apart.
    fn push_from_cart(&mut self, i: usize, index: &mut CartIndex) {
        let reach = f64::from(0.2f32);
        let hitbox = self.carts[i].bounds().inflate(Vec3::new(reach, 0.0, reach));
        let mut near = std::mem::take(&mut index.near);
        if !index.carts_near(&self.carts, i, hitbox, &mut near) {
            near.clear();
            near.extend(0..self.carts.len() as u32);
        }
        let allowed = self.cart_push_allowed(&self.carts, i, &near);
        for (k, &j) in near.iter().enumerate() {
            let j = j as usize;
            if !allowed[k] || j == i || !hitbox.intersects(self.carts[j].bounds()) {
                continue;
            }
            // AbstractMinecart.push(entity): `this` is cart j, `entity` cart i.
            let (this, other) = (&self.carts[j], &self.carts[i]);
            let (mut xa, mut za) = (
                other.position.x - this.position.x,
                other.position.z - this.position.z,
            );
            let dd = xa * xa + za * za;
            if dd < f64::from(1.0e-4f32) {
                continue;
            }
            let d = dd.sqrt();
            xa /= d;
            za /= d;
            let pow = (1.0 / d).min(1.0);
            xa = xa * pow * f64::from(0.1f32) * 0.5;
            za = za * pow * f64::from(0.1f32) * 0.5;
            // pushOtherMinecart (old movement): only along this cart's facing.
            let dir = glam::DVec2::new(
                other.position.x - this.position.x,
                other.position.z - this.position.z,
            )
            .normalize_or_zero();
            let r = f64::from(this.yaw * 0.017453292f32);
            let facing = glam::DVec2::new(f64::from(trig::cos(r)), f64::from(trig::sin(r)))
                .normalize_or_zero();
            if dir.dot(facing).abs() < f64::from(0.8f32) {
                continue;
            }
            let (mt, mo) = (this.velocity, other.velocity);
            let (ft, fo) = (
                this.kind == CartKind::Furnace,
                other.kind == CartKind::Furnace,
            );
            let (nt, no) = if fo && !ft {
                (
                    Vec3::new(mt.x * 0.2 + (mo.x - xa), mt.y, mt.z * 0.2 + (mo.z - za)),
                    Vec3::new(mo.x * 0.95, mo.y, mo.z * 0.95),
                )
            } else if !fo && ft {
                (
                    Vec3::new(mt.x * 0.95, mt.y, mt.z * 0.95),
                    Vec3::new(mo.x * 0.2 + (mt.x + xa), mo.y, mo.z * 0.2 + (mt.z + za)),
                )
            } else {
                let (xdd, zdd) = ((mo.x + mt.x) / 2.0, (mo.z + mt.z) / 2.0);
                (
                    Vec3::new(mt.x * 0.2 + (xdd - xa), mt.y, mt.z * 0.2 + (zdd - za)),
                    Vec3::new(mo.x * 0.2 + (xdd + xa), mo.y, mo.z * 0.2 + (zdd + za)),
                )
            };
            self.carts.update(j, |c| c.velocity = nt);
            self.carts.update(i, |c| c.velocity = no);
        }
        index.near = near;
        self.pickup_from_cart(i, index);
    }
    /// `OldMinecartBehavior.pushAndPickupEntities` for living entities in cart
    /// `i`'s box (0.2 wider on each side): an eligible mob boards a moving
    /// rideable cart (`startRiding`); others get `Entity.push`.
    fn pickup_from_cart(&mut self, i: usize, index: &mut CartIndex) {
        let v = self.carts[i].velocity;
        if self.carts[i].kind != CartKind::Rideable || v.x * v.x + v.z * v.z < 0.01 {
            return;
        }
        let reach = f64::from(0.2f32);
        let id = self.carts[i].id;
        let pos = self.carts[i].position;
        let hitbox = self.carts[i].bounds().inflate(Vec3::new(reach, 0.0, reach));
        let mut near = std::mem::take(&mut index.near);
        let mounted = index.mobs_near(&self.mobs, id, hitbox, &mut near);
        let mut occupied = self.cart_is_vehicle(id);
        if mounted.is_none() {
            near.clear();
            near.extend(0..self.mobs.len() as u32);
        }
        // The box first: it turns away nearly every mob of the level.
        near.retain(|&j| {
            let m = &self.mobs[j as usize];
            !m.removed && m.extra.mount != Some(id) && hitbox.intersects(m.bounds())
        });
        let candidates: Vec<u32> = if near.is_empty() {
            Vec::new()
        } else {
            let (teams, own) = (self.mob_teams(), self.team_with_owner(id, || None));
            // A type's explicit refusal also wins over the shulker pickup exception.
            // `Entity.startRiding` and `Entity.push` both refuse what carries the cart.
            let carriers = self.vehicle_carriers(id);
            near.iter()
                .map(|&j| &self.mobs[j as usize])
                .filter(|m| {
                    m.kind.flags.is_pushable != Some(false)
                        && offered_pickup(m.pushable(), m.species(), m.alive())
                        && !carriers.contains(&m.id)
                        && pushable_by(own, teams.of(Who::Mob(m.id)), true)
                })
                .map(|m| m.id)
                .collect()
        };
        index.near = near;
        for mob in candidates {
            // By id: a mod's mount hook may have removed mobs since the list
            // was made, which moves the others' indices.
            let Some(j) = self.mobs.iter().position(|m| m.id == mob) else {
                continue;
            };
            let species = self.mobs[j].species();
            let player = &*self.mobs[j].kind.id == "minecraft:player";
            let cooldown = self.mobs[j].extra.boarding_cooldown;
            let passenger = self.mobs[j].extra.mount.is_some();
            if pickup_instead_of_push(species, passenger, occupied) && !player {
                // Entity.startRiding: a mod may cancel it (EntityMountEvent).
                if can_ride_cart(species, cooldown)
                    && self.native_mob_may_ride(mob, id, true)
                    && let Some(j) = self.mobs.iter().position(|m| m.id == mob)
                {
                    let m = &mut self.mobs[j];
                    horizon_client::mobs::shulker::on_start_riding(m);
                    m.extra.mount = Some(id);
                    m.extra.passenger = true;
                    m.ai.nav.stop();
                    m.needs_sync = true;
                    occupied = true;
                    self.seat_mob(mob);
                    self.break_leash(mob, true, false);
                    self.note_started_riding(id);
                    self.vehicle_picked_up();
                    self.note_vehicle_picked_up_mob(mob, id);
                }
                continue;
            }
            if !takes_push_from_cart(species) {
                continue;
            }
            let other = self.mobs[j].position;
            let Some(v) = super::boat_passengers::push_impulse(pos, other) else {
                continue;
            };
            if !occupied {
                self.carts
                    .update(i, |c| c.velocity = c.velocity.subtract(v));
            }
            let m = &mut self.mobs[j];
            if m.pushable() {
                m.velocity = m.velocity.add_vector(v);
                m.needs_sync = true;
            }
        }
    }
    /// `NewMinecartBehavior.pushAndPickupEntities`, run by
    /// `AbstractMinecart.move` after each experimental move: a rideable
    /// cart takes the first rider its 0.2-wider box offers; only when
    /// the move collided does it then push what its own box holds
    /// (players, iron golems, other carts, anyone riding something).
    /// Returns whether the move continues: a rider was picked up and
    /// nothing was pushed.
    pub(super) fn new_cart_push_and_pickup(
        &mut self,
        c: &mut Minecart,
        horizontal_collision: bool,
        vertical_collision: bool,
    ) -> bool {
        let mut picked_up = false;
        if c.kind == CartKind::Rideable && !self.cart_is_vehicle(c.id) {
            let hitbox = c
                .bounds()
                .inflate(Vec3::new(f64::from(0.2f32), 0.0, f64::from(0.2f32)));
            let (teams, own) = (self.mob_teams(), self.team_with_owner(c.id, || None));
            let candidate = self
                .mobs
                .iter()
                .find(|m| {
                    !m.removed
                        && m.extra.mount != Some(c.id)
                        && hitbox.intersects(m.bounds())
                        && m.kind.flags.is_pushable != Some(false)
                        && offered_pickup(m.pushable(), m.species(), m.alive())
                        && pushable_by(own, teams.of(Who::Mob(m.id)), true)
                        && pickup_instead_of_push(m.species(), m.extra.mount.is_some(), false)
                        && &*m.kind.id != "minecraft:player"
                        && can_ride_cart(m.species(), m.extra.boarding_cooldown)
                        // `Entity.startRiding` refuses what carries the cart.
                        && !self.vehicle_carriers(c.id).contains(&m.id)
                })
                .map(|m| m.id);
            if let Some(mob) = candidate
                && self.native_mob_may_ride(mob, c.id, true)
                && let Some(j) = self.mobs.iter().position(|m| m.id == mob)
            {
                let m = &mut self.mobs[j];
                horizon_client::mobs::shulker::on_start_riding(m);
                m.extra.mount = Some(c.id);
                m.extra.passenger = true;
                m.ai.nav.stop();
                m.needs_sync = true;
                picked_up = true;
                self.seat_mob(mob);
                self.break_leash(mob, true, false);
                self.note_started_riding(c.id);
                self.vehicle_picked_up();
                self.note_vehicle_picked_up_mob(mob, c.id);
            }
        }
        if !horizontal_collision && !vertical_collision {
            return false;
        }
        let mut pushed = false;
        let reach = f64::from(1.0e-7f32);
        let hitbox = c.bounds().inflate(Vec3::new(reach, reach, reach));
        if c.kind == CartKind::Rideable {
            // `EntitySelector.pushableBy(cart)`, as the pickup query above
            // and vanilla's push query both apply it.
            let (teams, own) = (self.mob_teams(), self.team_with_owner(c.id, || None));
            let ids: Vec<u32> = self
                .mobs
                .iter()
                .filter(|m| {
                    !m.removed
                        && hitbox.intersects(m.bounds())
                        && m.kind.flags.is_pushable != Some(false)
                        && pushable_by(own, teams.of(Who::Mob(m.id)), true)
                })
                .map(|m| m.id)
                .collect();
            let carriers = if ids.is_empty() {
                Vec::new()
            } else {
                self.vehicle_carriers(c.id)
            };
            for mob in ids {
                let Some(j) = self.mobs.iter().position(|m| m.id == mob) else {
                    continue;
                };
                let (species, player, passenger, own_passenger) = {
                    let m = &self.mobs[j];
                    (
                        m.species(),
                        &*m.kind.id == "minecraft:player",
                        m.extra.mount.is_some(),
                        m.extra.mount == Some(c.id) || carriers.contains(&m.id),
                    )
                };
                if !(player
                    || species == Species::IronGolem
                    || passenger
                    || self.cart_is_vehicle(c.id))
                {
                    continue;
                }
                pushed = true;
                // `Entity.push(cart)` is a no-op for this cart's own
                // passenger or carrier (`isPassengerOfSameVehicle`), which the
                // pickup above may just have boarded: vanilla still
                // counts the push, so the move does not continue, but
                // no impulse passes either way.
                if own_passenger {
                    continue;
                }
                // `entity.push(cart)`: `Entity.push(Entity)` both ways.
                let other = self.mobs[j].position;
                let Some(v) = super::boat_passengers::push_impulse(c.position, other) else {
                    continue;
                };
                if !self.cart_is_vehicle(c.id) {
                    c.velocity = c.velocity.subtract(v);
                }
                let m = &mut self.mobs[j];
                if m.pushable() {
                    m.velocity = m.velocity.add_vector(v);
                    m.needs_sync = true;
                }
            }
        }
        // Another cart in the box: `AbstractMinecart.push` on it, whose
        // `pushOtherMinecart` has no facing gate under the experiment.
        let others: Vec<usize> = self
            .carts
            .iter()
            .enumerate()
            .filter(|(_, o)| o.id != c.id && hitbox.intersects(o.bounds()))
            .map(|(j, _)| j)
            .collect();
        for j in others {
            pushed = true;
            let (this, other_pos, other_vel, other_furnace) = (
                c.velocity,
                self.carts[j].position,
                self.carts[j].velocity,
                self.carts[j].kind == CartKind::Furnace,
            );
            let (mut xa, mut za) = (other_pos.x - c.position.x, other_pos.z - c.position.z);
            let dd = xa * xa + za * za;
            if dd < f64::from(1.0e-4f32) {
                continue;
            }
            let d = dd.sqrt();
            xa /= d;
            za /= d;
            let pow = (1.0 / d).min(1.0);
            xa = xa * pow * f64::from(0.1f32) * 0.5;
            za = za * pow * f64::from(0.1f32) * 0.5;
            let ft = c.kind == CartKind::Furnace;
            let (nt, no) = if other_furnace && !ft {
                (
                    Vec3::new(
                        this.x * 0.2 + (other_vel.x - xa),
                        this.y,
                        this.z * 0.2 + (other_vel.z - za),
                    ),
                    Vec3::new(other_vel.x * 0.95, other_vel.y, other_vel.z * 0.95),
                )
            } else if !other_furnace && ft {
                (
                    Vec3::new(this.x * 0.95, this.y, this.z * 0.95),
                    Vec3::new(
                        other_vel.x * 0.2 + (this.x + xa),
                        other_vel.y,
                        other_vel.z * 0.2 + (this.z + za),
                    ),
                )
            } else {
                let (xdd, zdd) = ((other_vel.x + this.x) / 2.0, (other_vel.z + this.z) / 2.0);
                (
                    Vec3::new(this.x * 0.2 + (xdd - xa), this.y, this.z * 0.2 + (zdd - za)),
                    Vec3::new(
                        other_vel.x * 0.2 + (xdd + xa),
                        other_vel.y,
                        other_vel.z * 0.2 + (zdd + za),
                    ),
                )
            };
            c.velocity = nt;
            self.carts.update(j, |o| o.velocity = no);
        }
        picked_up && !pushed
    }
    /// `positionRider` for the mobs in minecarts: each sits on the cart's
    /// passenger attachment, less its own vehicle attachment.
    pub(super) fn seat_cart_mobs(&mut self, riding: &super::passengers::Riders) {
        for i in 0..self.carts.len() {
            let id = self.carts[i].id;
            let Some(js) = riding.get(&id) else {
                continue;
            };
            let (pos, prev) = (self.carts[i].position, self.carts[i].previous);
            let cart_box = self.carts[i].bounds();
            let seats: Vec<(usize, f64, f64)> = js
                .iter()
                .map(|&j| {
                    let m = &self.mobs[j];
                    // Minecart's box is 0.98 wide.
                    let attachment = riders::vehicle_attachment(m, 0.98);
                    (j, attachment, cart_seat_offset(m.species(), attachment))
                })
                .collect();
            for (j, attachment, offset) in seats {
                let m = &mut self.mobs[j];
                m.seated(id, attachment, cart_box);
                m.position = cart_seat(pos, offset);
                m.previous = cart_seat(prev, offset);
                m.velocity = Vec3::ZERO;
                m.fall_distance = 0.0;
                m.on_ground = false;
                m.extra.passenger = true;
                m.ai.nav.stop();
            }
        }
    }
    /// `Entity.setRemoved` for the cart at `i`.
    pub(super) fn eject_cart_mobs(&mut self, i: usize) {
        let cart = &self.carts[i];
        self.dismount_removed_passengers(cart.id, Some(cart.position.y));
    }
    /// Refuse a removed target before carrying its owning slot into a tick clone.
    pub(super) fn store_cart_back(&mut self, index: usize, cart: Minecart) -> bool {
        !self
            .persist
            .removals
            .contains(&super::commands::Target::Cart(cart.id))
            && self.carts.store_back(index, cart)
    }

    /// Standalone pass for native callers and fixtures. World ticks use the
    /// fallible entry point to propagate errors from intervening level events.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "native mods may tick this vehicle type directly")
    )]
    pub(super) fn tick_carts(&mut self) {
        self.tick_ordered_carts().unwrap();
    }

    /// Every cart but the ridden one (which ticks with its rider).
    pub(super) fn tick_ordered_carts(&mut self) -> horizon_client::Result<()> {
        self.native_cart_sizes();
        self.vehicles_ticking(true);
        let result = self.tick_carts_now();
        self.vehicles_ticking(false);
        horizon_threads::work::clear_work();
        result
    }
    /// `Entity.rideTick`: a cart that rides something ticks from rest, then its vehicle seats it.
    fn rest_riding_cart(&mut self, i: usize) {
        if self.carts[i].velocity != Vec3::ZERO && self.vehicle_rides(self.carts[i].id) {
            self.carts.update(i, |c| c.velocity = Vec3::ZERO);
        }
    }
    fn tick_carts_now(&mut self) -> horizon_client::Result<()> {
        self.push_carts();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        // A server player's minecart moves with its rider (lan_vehicles.rs).
        // Only the loop over the carts asks who rides one: with no cart, nobody.
        let mut ridden = if self.carts.is_empty() {
            Vec::new()
        } else {
            self.guest_vehicles()
        };
        // By id: an exploding cart can destroy or prime others mid-loop.
        let ids: Vec<u32> = self.carts.iter().map(|c| c.id).collect();
        let mut deferred_ids = Vec::new();
        let mut index = CartIndex {
            pass: true,
            ..Default::default()
        };
        let mut hint = 0;
        for &id in &ids {
            let Some(mut i) = cart_at(&self.carts, id, hint) else {
                continue;
            };
            let join = self.carts[i].join;
            let p = self.carts[i].position;
            let (bx, bz) = (
                horizon_core::jmath::floor_i32(p.x),
                horizon_core::jmath::floor_i32(p.z),
            );
            if Some(id) != self.riding
                && !ridden.contains(&id)
                && !self.vehicle_rides(id)
                && ticking(bx, bz)
                && self.blocked_by_later(super::ordered_tick::Batch::Tridents, join)
                && self.ordered_pending_before(join)
                && self.nobody_aboard(id)
                && !self
                    .creatures
                    .projectiles
                    .min_join()
                    .is_some_and(|other| other < join)
                && self.ordered.general_min() >= join
                && self.ordered.late_stand_cut() >= join
            {
                self.defer_cart(join, id);
                deferred_ids.push(id);
                continue;
            }
            if self.advance_items_before_vehicle(super::ordered_tick::Batch::Tridents, id, join)? {
                index.forget_carts();
                ridden = self.guest_vehicles();
                let Some(slot) = cart_at(&self.carts, id, i) else {
                    continue;
                };
                i = slot;
            }
            hint = i + 1;
            let p = self.carts[i].position;
            let (mut bx, mut bz) = (
                horizon_core::jmath::floor_i32(p.x),
                horizon_core::jmath::floor_i32(p.z),
            );
            if Some(id) == self.riding || ridden.contains(&id) || !ticking(bx, bz) {
                continue;
            }
            if self.carts[i].kind == CartKind::Rideable
                && !self.cart_is_vehicle(id)
                && self.pre_tick_mobs_before_vehicle(
                    id,
                    self.carts[i].join,
                    self.carts[i]
                        .bounds()
                        .expand_towards(self.carts[i].velocity)
                        .inflate(Vec3::new(3.0, 2.0, 3.0)),
                    super::creatures::PickupVehicle::Cart,
                )?
            {
                index.forget_carts();
                ridden = self.guest_vehicles();
                let Some(slot) = cart_at(&self.carts, id, i) else {
                    continue;
                };
                i = slot;
                hint = i + 1;
                let p = self.carts[i].position;
                (bx, bz) = (
                    horizon_core::jmath::floor_i32(p.x),
                    horizon_core::jmath::floor_i32(p.z),
                );
                if Some(id) == self.riding || ridden.contains(&id) || !ticking(bx, bz) {
                    continue;
                }
            }
            // Before the mods hear of the tick: a velocity they set in it counts.
            self.rest_riding_cart(i);
            let kind = self.carts[i].kind.id();
            horizon_threads::work::set_chunk(bx >> 4, bz >> 4);
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(kind));
            if !self.native_tick_pre_one(&mut round, id, kind) {
                continue;
            }
            let Some(i) = self.cart_in_world(id, i, &round, kind) else {
                continue;
            };
            // The ticked copy takes the loot roll instead of copying it: only
            // opening the cart, a command or a save reads it, never a tick, and
            // a mineshaft's chest cart carries its whole roll as NBT. The
            // stored cart keeps its slots for whatever reads them meanwhile.
            let (due, section_step) =
                self.with_entity_held_out(id, |game| section_steps::tick(game, id, i, &mut index));
            section_steps::tell(self, id, section_step);
            if due {
                self.perform_cart_command(id);
                index.forget_carts();
            }
            // After the ticked cart is stored: a mod reads and changes the cart as it is now.
            self.native_tick_post_one(&round, id, kind);
        }
        horizon_threads::work::clear_work();
        // On the server for every cart, the ridden ones too.
        let regular: Vec<u32> = ids
            .into_iter()
            .filter(|id| !deferred_ids.contains(id))
            .collect();
        self.cart_after_ticks(&regular, &round, &ticking);
        Ok(())
    }

    fn cart_after_ticks(
        &mut self,
        ids: &[u32],
        round: &super::native_ticks::TickRound,
        ticking: &impl Fn(i32, i32) -> bool,
    ) {
        let mut hint = 0;
        for &id in ids {
            if round.canceled(id) {
                continue;
            }
            if let Some(i) = cart_at(&self.carts, id, hint) {
                hint = i + 1;
                let p = self.carts[i].position;
                let (bx, bz) = (
                    horizon_core::jmath::floor_i32(p.x),
                    horizon_core::jmath::floor_i32(p.z),
                );
                if ticking(bx, bz) {
                    horizon_threads::work::set_chunk(bx >> 4, bz >> 4);
                    horizon_threads::work::set_entity(horizon_threads::work::entity_id(
                        self.carts[i].kind.id(),
                    ));
                    self.cart_fire_tick(id, i);
                    self.cart_cactus_tick(id, i);
                    self.cart_rider_falls(id, i);
                    self.cart_lava_tick(id, i);
                }
            }
        }
    }

    /// Tick the unridden carts that joined after an earlier entity of a later
    /// batch: that entity has now ticked, and the ordered entities before the
    /// cart's turn tick ahead of it, in join order.
    pub(super) fn tick_deferred_carts(&mut self) -> horizon_client::Result<()> {
        if self.ordered.deferred_carts.is_empty() {
            return Ok(());
        }
        let mut deferred = std::mem::take(&mut self.ordered.deferred_carts);
        deferred.sort_unstable();
        self.native_cart_sizes();
        self.vehicles_ticking(true);
        let result = self.tick_deferred_carts_now(&deferred);
        self.vehicles_ticking(false);
        horizon_threads::work::clear_work();
        result
    }

    fn tick_deferred_carts_now(
        &mut self,
        deferred: &[(horizon_client::join_seq::JoinSeq, u32)],
    ) -> horizon_client::Result<()> {
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        let mut index = CartIndex {
            pass: true,
            ..Default::default()
        };
        for &(join, id) in deferred {
            let Some(i) = self.carts.locate(join) else {
                continue;
            };
            if self.carts[i].id != id {
                continue;
            }
            let p = self.carts[i].position;
            let (bx, bz) = (
                horizon_core::jmath::floor_i32(p.x),
                horizon_core::jmath::floor_i32(p.z),
            );
            if !ticking(bx, bz) {
                continue;
            }
            let cut = join.min(self.ordered.general_min());
            if cut != horizon_client::join_seq::JoinSeq::MAX {
                let written = self.carts.stamp();
                self.run_ordered_ticks(cut, false)?;
                forget_written_carts(&mut index, &self.carts, written);
            }
            let Some(i) = self.carts.locate(join) else {
                continue;
            };
            if self.carts[i].id != id {
                continue;
            }
            let p = self.carts[i].position;
            let (bx, bz) = (
                horizon_core::jmath::floor_i32(p.x),
                horizon_core::jmath::floor_i32(p.z),
            );
            if !ticking(bx, bz) {
                continue;
            }
            self.rest_riding_cart(i);
            let kind = self.carts[i].kind.id();
            horizon_threads::work::set_chunk(bx >> 4, bz >> 4);
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(kind));
            if !self.native_tick_pre_one(&mut round, id, kind) {
                continue;
            }
            let Some(i) = self.cart_in_world(id, i, &round, kind) else {
                continue;
            };
            let before: Vec<u32> = self
                .resident_riders(id)
                .into_iter()
                .map(|j| self.mobs[j].id)
                .collect();
            let written = self.mobs.stamp();
            let (due, section_step) =
                self.with_entity_held_out(id, |game| section_steps::tick(game, id, i, &mut index));
            // A cart that was not stored may have left the grid its new box.
            if section_step.is_none() {
                index.forget_carts();
            }
            section_steps::tell(self, id, section_step);
            // A mob boards by a write to the list: none since `before`, none boarded.
            let mut newly = if self.mobs.stamp() == written {
                Vec::new()
            } else {
                self.resident_riders(id)
            };
            newly.retain(|&j| !before.contains(&self.mobs[j].id));
            if !newly.is_empty() {
                let mut riding = super::passengers::Riders::default();
                riding.insert(id, newly);
                self.seat_cart_mobs(&riding);
            }
            if due {
                self.perform_cart_command(id);
                index.forget_carts();
            }
            self.native_tick_post_one(&round, id, kind);
        }
        horizon_threads::work::clear_work();
        let ids: Vec<u32> = deferred.iter().map(|&(_, id)| id).collect();
        self.cart_after_ticks(&ids, &round, &ticking);
        Ok(())
    }
    /// `LavaFluid.entityInside` and cauldrons can each queue a hurt per
    /// block per pass. The cart's own tick adds another when immersed.
    /// Apply them once the cart is stored, stopping when a hurt breaks it.
    fn cart_lava_tick(&mut self, id: u32, slot: usize) {
        let Some(i) = cart_at(&self.carts, id, slot) else {
            return;
        };
        let hits = self.carts[i].lava_hits;
        if hits == 0 {
            return;
        }
        self.carts.update(i, |c| c.lava_hits = 0);
        self.ignite_cart(id, i, 300);
        let c = &self.carts[i];
        if !c.in_lava && (c.in_water || self.in_rain(c.position, c.position.y + HEIGHT)) {
            self.clear_cart_fire(id);
        }
        for _ in 0..hits {
            let Some(i) = cart_at(&self.carts, id, slot) else {
                return;
            };
            let p = self.carts[i].position;
            let kind = self.carts[i].kind.id();
            let source = horizon_client::health::HurtSource {
                damage_type: "minecraft:lava",
                causing: 0,
                direct: 0,
                position: None,
            };
            let vanilla = self.saved_refuses_damage(id, "minecraft:lava", false);
            let silent = self.entity_silent(id);
            if !self.native_nonliving_invulnerable(id, kind, source, vanilla)
                && self.hurt_cart_result(i, 4.0, false, true, CartHit::default())
                && !silent
            {
                self.lava_hurt_sound([p.x, p.y, p.z]);
            }
        }
    }
}
