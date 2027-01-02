use super::*;

impl Projectile {
    /// `Entity.isOnFire`. `WitherSkull.isOnFire` and `ShulkerBullet.isOnFire`
    /// always return false.
    pub fn on_fire(&self) -> bool {
        !matches!(
            self.kind,
            ProjectileKind::WitherSkull { .. } | ProjectileKind::ShulkerBullet { .. }
        ) && (self.fire_ticks > 0 || self.synced_fire)
    }
    /// `Entity.igniteForTicks`: the longer fire wins.
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        if self.fire_ticks < ticks {
            self.fire_ticks = ticks;
        }
    }
    /// `Entity.clearFire`: it counts from below zero, which `on_fire` reads as out.
    pub fn clear_fire(&mut self) {
        self.fire_ticks = self.fire_ticks.min(0);
    }
    /// `Entity.igniteForSeconds`: an arrow keeps its fire in its
    /// `AbstractArrow` state, every other kind in its own.
    pub fn ignite_for_seconds(&mut self, seconds: f32) {
        match self.arrow.as_mut() {
            Some(a) => a.ignite_for_seconds(seconds),
            None => self.ignite_for_ticks((seconds * 20.0).floor() as i32),
        }
    }
    /// `Entity.baseTick` counts down active fire after block effects, for the
    /// kinds whose tick applies the blocks' effects before `Projectile.tick`
    /// (`ThrowableProjectile`, `AbstractHurtingProjectile`). `LlamaSpit` and
    /// `ShulkerBullet` run the base tick first instead ([`Self::fire_base_tick`]),
    /// and llama spit never applies block effects. The two item fireballs then
    /// renew their own flame in `AbstractHurtingProjectile.tick`.
    pub(super) fn fire_tick(&mut self, w: &impl ProjectileWorld, from: Vec3, client_side: bool) {
        if !(self.is_throwable_projectile() || self.is_hurting_projectile()) {
            return;
        }
        let previous_fire_ticks = self.fire_ticks;
        if self.in_fire(w) {
            // BaseFireBlock.fireIgnite: a non-player counts up to zero before
            // it can catch fire again.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.ignite_for_ticks(160);
            }
        }
        self.touching_lava = w.in_lava(self.bounds());
        if self.touching_lava {
            // LavaFluid.entityInside's LAVA_IGNITE (`Entity.lavaIgnite`, 15 s).
            // Its lava hurt does nothing to these kinds (`Projectile.hurtServer`
            // only marks them hurt, a hurting projectile's refuses it outright).
            self.ignite_for_ticks(300);
        }
        // `isOnFire`, false for a skull.
        let can_burn = !client_side && !matches!(self.kind, ProjectileKind::WitherSkull { .. });
        let was_burning = can_burn && previous_fire_ticks > 0;
        if can_burn && self.fire_ticks > 0 {
            let (fall, reset_at) = (self.block_contact_fall_distances)
                .map_or((self.fall_distance, None), |f| (f.before, f.reset_at));
            self.put_out.1 = w.put_out_by(from, self.position, self.bounds(), fall, reset_at);
        }
        if !self.put_out.1.is_empty() || w.in_water(self.bounds()) {
            self.clear_fire();
        }
        if was_burning && self.fire_ticks <= 0 {
            // Entity.playEntityOnFireExtinguishedSound.
            let random = self.entity_random();
            self.put_out.0 = Some(1.6 + (random.next_float() - random.next_float()) * 0.4);
        }
        let sync_fire = !client_side;
        let burning =
            self.fire_ticks > 0 && !matches!(self.kind, ProjectileKind::WitherSkull { .. });
        if sync_fire && !burning && self.fire_ticks <= previous_fire_ticks {
            // Entity.applyEffectsFromBlocks resets fire immunity when the entity
            // is not burning and no block ignited it. A skull always reports
            // isOnFire=false, even when its saved remainingFireTicks is positive.
            self.fire_ticks = 0;
        }
        if self.fire_ticks > 0 {
            self.fire_ticks -= 1;
        }
        if sync_fire {
            // Entity.setSharedFlagOnFire runs before the fireball's own ignition.
            self.synced_fire = self.fire_ticks > 0 || self.has_visual_fire;
        }
        if self.kind.is_item_fireball() {
            self.ignite_for_ticks(20);
        }
    }
    /// `Entity.baseTick`'s fire step for the kinds whose tick calls
    /// `Projectile.tick` before moving (`LlamaSpit`, `ShulkerBullet`): on-fire
    /// damage at every 20th remaining tick (held in lava), then the countdown,
    /// then the shared on-fire flag. Returns true when the damage destroyed
    /// the projectile: `ShulkerBullet.hurtServer` discards a bullet for any
    /// damage (an `Invulnerable` bullet included, its hurt reads no immunity),
    /// while llama spit's `Projectile.hurtServer` only marks it hurt. The lava
    /// hold reads `Entity.isInLava` (`!firstTick && isInFluid(LAVA)`): a
    /// projectile that has not ticked yet (`age` 0, as `tick_inner` has not
    /// raised it) is never in lava for the hold, so a first-tick bullet in
    /// lava burns up before it moves instead of after.
    pub(super) fn fire_base_tick(&mut self, w: &impl ProjectileWorld, client_side: bool) -> bool {
        if client_side {
            // `Entity.baseTick` off a server level only clears the fire; the
            // synced flag rides the server's packets.
            self.clear_fire();
            return false;
        }
        let mut destroyed = false;
        if self.fire_ticks > 0 {
            if self.fire_ticks % 20 == 0
                && (self.age == 0 || !w.in_lava(self.bounds()))
                && matches!(self.kind, ProjectileKind::ShulkerBullet { .. })
            {
                destroyed = true;
            }
            self.fire_ticks -= 1;
        }
        self.synced_fire = self.fire_ticks > 0 || self.has_visual_fire;
        if destroyed {
            self.fire_destroyed = true;
        }
        destroyed
    }
    /// `Entity.applyEffectsFromBlocks` for a shulker bullet, after its move:
    /// a fire block or lava ignites it and its hurt (`inFire`, `lavaHurt`)
    /// destroys it, water extinguishes it, and otherwise its fire is reset —
    /// a bullet always reports `isOnFire` false, so the reset runs unless a
    /// block ignited it this tick. Returns true when a hurt destroyed it.
    pub(super) fn fire_bullet_effects(
        &mut self,
        w: &impl ProjectileWorld,
        client_side: bool,
    ) -> bool {
        let previous_fire_ticks = self.fire_ticks;
        if self.in_fire(w) {
            // BaseFireBlock.fireIgnite, then its `runAfter` hurt.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.ignite_for_ticks(160);
            }
            if !client_side {
                self.fire_destroyed = true;
                return true;
            }
        }
        if w.in_lava(self.bounds()) {
            // LavaFluid's LAVA_IGNITE, then `lavaHurt` in its `runAfter`.
            self.ignite_for_ticks(300);
            if !client_side {
                self.fire_destroyed = true;
                self.lava_destroyed = true;
                return true;
            }
        }
        if w.in_water(self.bounds()) {
            self.clear_fire();
        }
        if !client_side && self.fire_ticks <= previous_fire_ticks {
            self.fire_ticks = 0;
        }
        false
    }
    /// Drain this tick's fire destruction: the caller plays the bullet's
    /// hurt sound and particles (`ShulkerBullet.hurtServer`).
    pub fn take_fire_destroyed(&mut self) -> bool {
        std::mem::take(&mut self.fire_destroyed)
    }
    /// Whether the block at `pos`, which this tick's move hit, put the fire out. A hit on the world
    /// border is not one on its block.
    pub fn put_out_by_hit(&self, pos: [i32; 3]) -> bool {
        !self.hit_border && self.put_out.1.iter().any(|p| [p.x, p.y, p.z] == pos)
    }
    /// `Projectile.hitTargetOrDeflectSelf` of a tick whose fire melted the block it hit: no `onHit`,
    /// and the projectile flies on from there. Returns whether it stays in the level.
    pub fn fly_on_from_melted(&mut self, w: &impl ProjectileWorld) -> bool {
        self.touching_water = w.in_water(self.bounds());
        self.velocity = w.pushed_by_currents(self.bounds(), self.velocity);
        self.position.y >= w.below_world_y()
    }
    /// Drain what put the fire out this tick: the extinguish sound's pitch, and the powder
    /// snow and cauldrons that did it.
    pub fn take_put_out(&mut self) -> (Option<f32>, Vec<BlockPos>) {
        std::mem::take(&mut self.put_out)
    }
    /// Drain whether this tick's destroying hurt was lava's: the caller then
    /// also plays `Entity.lavaHurt`'s generic burn sound.
    pub fn take_lava_destroyed(&mut self) -> bool {
        std::mem::take(&mut self.lava_destroyed)
    }
    /// Whether `AbstractHurtingProjectile.killIfTooHigh` removed this projectile
    /// before normal collision impact hooks could observe it.
    pub fn was_height_removed(&self) -> bool {
        self.height_removed
    }
    /// `Entity.checkInsideBlocks`: the blocks under the box, deflated by 1e-7
    /// so a box sitting exactly on a block boundary is not inside it.
    pub(super) fn in_fire(&self, w: &impl ProjectileWorld) -> bool {
        let b = self.bounds().deflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        let (lo, hi) = (b.min_position(), b.max_position());
        for x in (lo.x).floor() as i32..=(hi.x).floor() as i32 {
            for y in (lo.y).floor() as i32..=(hi.y).floor() as i32 {
                for z in (lo.z).floor() as i32..=(hi.z).floor() as i32 {
                    if w.ignites([x, y, z]) {
                        return true;
                    }
                }
            }
        }
        false
    }
}
