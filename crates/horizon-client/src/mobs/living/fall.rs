//! Fall tracking, fall-damage mitigation/impulses, block landing rules, and landing dust/sounds.
use super::*;

/// How many block particles a landing throws up
/// (`(int)(min(0.2F + power / 15, 2.5) * 150)`), none when the fall is within
/// `safe_fall_distance` (`power = max(floor(fall + 1.0E-6 - safe), 0)`).
pub(super) fn landing_dust_count(fall_distance: f64, safe_fall_distance: f64) -> Option<i32> {
    let power = f64::from(((fall_distance + 1.0e-6 - safe_fall_distance).floor_i32()).max(0));
    (power > 0.0).then(|| (150.0 * (f64::from(0.2_f32) + power / 15.0).min(2.5)) as i32)
}
/// Where the dust starts: at the mob, or, when its own block is not the one it
/// landed on (`landing`), on that block's face toward the mob.
pub(super) fn landing_dust_at(position: Vec3, landing: [i32; 3]) -> Vec3 {
    if landing[0] == position.x.floor_i32() && landing[2] == position.z.floor_i32() {
        return position;
    }
    let dx = position.x - f64::from(landing[0]) - 0.5;
    let dz = position.z - f64::from(landing[2]) - 0.5;
    let scale = dx.abs().max(dz.abs());
    Vec3::new(
        f64::from(landing[0]) + 0.5 + dx / scale * 0.5,
        position.y,
        f64::from(landing[2]) + 0.5 + dz / scale * 0.5,
    )
}

impl Mob {
    /// `checkFallDamage` as the species has it: Strider's lava breaks any fall
    /// (the fluid state waits for the next baseTick); Bat's and Bee's do nothing.
    pub(super) fn species_check_fall_damage(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        self.check_fall_damage(w, level, moved, events);
    }
    /// `handleMoveVehicle` for a mount its rider's client moves, after the move:
    /// `setOnGroundWithMovement` with the client's ground (`checkSupportingBlock`),
    /// then the fall check with the client's move `delta`. The server's
    /// `Entity.move` counted no fall: it isn't the mount's authority.
    pub fn client_moved_fall(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        delta: Vec3,
        on_ground: bool,
        events: &mut Vec<MobEvent>,
    ) {
        self.on_ground = on_ground;
        self.check_supporting_block(w, Some(delta));
        self.species_check_fall_damage(w, level, delta, events);
    }
    /// `Entity.move(PLAYER, delta)` in `handleMoveVehicle` for a mount its
    /// rider's client moves, from `from` to where the server's own collisions
    /// let it go (`movement`): `setOnGroundWithMovement` only when the move
    /// went up or down (the server isn't the mount's authority), then
    /// `applyMovementEmissionAndPlaySound`, since the server is not the
    /// client (`!level().isClientSide()`). So the server plays the hoof
    /// steps, gallops and swim strokes and sends the step game event to
    /// every player, the rider too. The move's position is left to the
    /// caller's `absSnapTo`, and the steps walked stay even when the move is
    /// put back.
    pub fn client_moved_emission(
        &mut self,
        w: &MobWorld,
        from: Vec3,
        delta: Vec3,
        movement: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        let before = self.position;
        self.position = from.add_vector(movement);
        if self.no_physics {
            self.horizontal_collision = false;
            self.vertical_collision = false;
            self.vertical_collision_below = false;
        } else {
            let differs = |a: f64, b: f64| (b - a).abs() >= f64::from(1.0e-5_f32);
            self.horizontal_collision =
                differs(delta.x, movement.x) || differs(delta.z, movement.z);
            if delta.y.abs() > 0.0 {
                let vertical = delta.y != movement.y;
                self.vertical_collision = vertical;
                self.vertical_collision_below = vertical && delta.y < 0.0;
                // verticalCollisionBelow, then checkSupportingBlock.
                self.on_ground = self.vertical_collision_below;
                self.check_supporting_block(w, Some(movement));
            }
        }
        self.movement_emission(w, movement, events);
        self.position = before;
    }
    /// `LivingEntity.setIgnoreFallDamageFromCurrentImpulse`: waive fall
    /// damage from the current impulse (a mace smash), credited only below
    /// `impact` for the grace the context keeps (40 ticks, counted down in
    /// the tick beside `base_tick`).
    pub(in crate::mobs) fn set_ignore_fall_damage(&mut self, ignore: bool, impact: Option<Vec3>) {
        if ignore {
            self.impulse_grace_time = self.impulse_grace_time.max(40);
            self.impulse_impact_pos = impact;
        } else {
            self.impulse_grace_time = 0;
        }
    }
    /// `LivingEntity.resetCurrentImpulseContext`.
    pub(in crate::mobs) fn reset_impulse(&mut self) {
        self.impulse_grace_time = 0;
        self.impulse_impact_pos = None;
    }
    /// `LivingEntity.tryResetCurrentImpulseContext`: the context ends once
    /// its grace has run out.
    pub(in crate::mobs) fn try_reset_impulse(&mut self) {
        if self.impulse_grace_time == 0 {
            self.reset_impulse();
        }
    }
    /// Whether a fall waiver is in force (`isIgnoringFallDamageFromCurrentImpulse`).
    pub(in crate::mobs) fn is_ignoring_fall_damage(&self) -> bool {
        self.impulse_impact_pos.is_some()
    }
    /// Take back an impulse context recorded for a blow that turned out not
    /// to land (`MaceItem.hurtEnemy` runs only inside `wasHurt`, which the
    /// tick cannot know), restoring the context that stood before the blow:
    /// only if the recorded one still stands, so a landing that already
    /// ended it keeps it ended.
    pub fn restore_impulse(&mut self, recorded: Vec3, prev: Option<Vec3>, prev_grace: i32) {
        if self.impulse_impact_pos == Some(recorded) {
            self.impulse_impact_pos = prev;
            self.impulse_grace_time = prev_grace;
        }
    }
    /// `PistonMovingBlockEntity.moveEntityByPiston` immediately applies the
    /// blocks along the straight segment from the old position to the new one.
    /// Use the push's own ground and support for a landing, even on an AI mob.
    pub fn piston_moved_fall(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        from: Vec3,
        on_ground: bool,
        events: &mut Vec<MobEvent>,
    ) {
        let moved = self.position.subtract(from);
        if self.fall_distance == 0.0 && moved.y >= 0.0 {
            return;
        }
        self.on_ground = on_ground;
        self.check_supporting_block(w, Some(moved));
        self.break_fall(
            w,
            MovementRecord {
                from,
                to: self.position,
                original: None,
            },
        );
        self.check_fall_damage(w, level, moved, events);
    }
    /// The part of `Entity.checkInsideBlocks` the fall check waits for: a resetting block the
    /// move's centre passes through (`Entity.onInsideBlock`) and water its box touches
    /// (`visitedFluidDuringMovement`). The rest of the walk is `effects_from_blocks`.
    pub(super) fn break_fall(&mut self, w: &MobWorld, movement: MovementRecord) {
        let resetting = w.block_tags.get("minecraft:fall_damage_resetting");
        let resets = |state| resetting.is_some_and(|tag| tag.contains(&*w.facts.get(state).name));
        let (lo, hi) = crate::block_contact::swept_cells(
            self.bounds_at(movement.from),
            self.bounds_at(movement.to),
        );
        if !crate::block_contact::may_hold_near(w.world, lo, hi, |state| {
            matches!(w.facts.get(state).fluid, Fluid::Water | Fluid::Modded) || resets(state)
        }) {
            return;
        }
        let broken = FallBreak::along(
            movement,
            |at| self.bounds_at(at),
            |at| {
                let (fluid, height) = w.fluid_height(at.x, at.y, at.z);
                let state = w.world.block(at.x, at.y, at.z);
                let breaks = fluid == Fluid::Water
                    || fluid == Fluid::Modded && w.fluid_tables.fluid(state).kind().resets_fall();
                FallCell {
                    resets: resets(state),
                    water: breaks.then(|| FallCell::fluid_box(at, height as f32)),
                }
            },
        );
        if broken.reset {
            self.fall_distance = 0.0;
        }
        self.fluids.touched_water |= broken.water;
    }
    /// `Entity.updateFallDistanceAndCheckFallDamage(moved.y, onGround, …)`
    /// dispatching to the species' `checkFallDamage`: the drop accumulates
    /// in double and scales by the fluids multiplier (water 0, lava 0.5)
    /// before any species' landing logic reads the fall.
    pub(super) fn check_fall_damage(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        moved: Vec3,
        events: &mut Vec<MobEvent>,
    ) {
        // 26.4 `Entity.updateFallDistanceAndCheckFallDamage` reads the
        // tick-start fluid interaction state and the water the move itself
        // touched (`break_fall`); fluids are not recomputed after the move
        // (that recomputation, and its splash, moved to the tick's
        // `updateFluidInteraction`).
        if moved.y < 0.0 {
            self.fall_distance -= moved.y;
        }
        self.fall_distance *= if self.fluids.in_water || self.fluids.touched_water {
            0.0
        } else {
            let lava: f32 = if self.fluids.in_lava { 0.5 } else { 1.0 };
            let modded = self.fluids.modded;
            f64::from(modded.map_or(lava, |m| lava.min(m.fall_distance_modifier)))
        };
        // Bat.checkFallDamage and Bee.checkFallDamage do nothing: the fall
        // they accumulated above is left standing.
        if matches!(
            self.species(),
            super::super::Species::Bat | super::super::Species::Bee
        ) {
            return;
        }
        // The stamp records the tick-start sample only; 26.4 does not
        // remeasure after moving, which would splash and reset the fall early.
        self.clear_fluid_measure();
        // Strider.checkFallDamage: in lava the fall is reset and the base never
        // runs, so a strider that drops into a lava sea lands with no damage and
        // no dust, and walks out of it owing nothing.
        if self.species() == super::super::Species::Strider && self.fluids.in_lava {
            self.fall_distance = 0.0;
            return;
        }
        if self.on_ground {
            // LivingEntity.checkFallDamage: landing runs the worn enchantments'
            // location effects (`onChangedBlock`), which the game does for the mob.
            if self.fall_distance > 0.0
                && let Some(location) = self.extra.location_effects.as_mut()
            {
                location.landed = true;
            }
            if self.fall_distance > 0.0 {
                self.landing_dust(w, events);
                self.fall_on_block(w, level, events);
            }
            self.fall_distance = 0.0;
        }
    }
    /// `LivingEntity.getAttributeValue(Attributes.SAFE_FALL_DISTANCE)`: the
    /// mob's attribute store with Jump Boost's `+1` per level `ADD_VALUE`
    /// modifier applied.
    pub fn safe_fall_distance(&self) -> f64 {
        super::super::armor::safe_fall_distance(self)
    }
    /// The block particles `LivingEntity.checkFallDamage` sends up from the
    /// block a mob lands on, by the power of the fall.
    pub(super) fn landing_dust(&self, w: &MobWorld, events: &mut Vec<MobEvent>) {
        let pos = self.block_on_legacy(w);
        let state = w.world.block(pos[0], pos[1], pos[2]);
        let Some(count) = landing_dust_count(self.fall_distance, self.safe_fall_distance()) else {
            return;
        };
        if w.facts.is_air(state) {
            return;
        }
        let at = landing_dust_at(self.position, pos);
        events.push(MobEvent::LandingDust {
            state,
            at: [at.x, at.y, at.z],
            count,
            // `sendParticles(..., 0.15)`: the crumbs fly up a little.
            speed: f64::from(0.15_f32),
        });
    }
    /// `Entity.getFluidInteractionBox` and the fluids in it: the box less 0.001,
    /// then the ridden boat's say (`AbstractBoat.modifyPassengerFluidInteractionBox`).
    /// `Block.fallOn` of the block under the mob (`Entity.checkFallDamage`):
    /// the block's own rule (hay, honey, slime, powder snow, a bed, a
    /// stalagmite, farmland, a turtle egg) decides how much of the fall hurts.
    pub(super) fn fall_on_block(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) {
        let pos = self.block_on_legacy(w);
        let state = w.world.block(pos[0], pos[1], pos[2]);
        let species = self.species();
        let entity = if super::super::doors::is_zombie(species) {
            LandingEntityKind::Zombie
        } else if species == super::super::Species::Turtle {
            LandingEntityKind::Turtle
        } else if species == super::super::Species::Bat {
            LandingEntityKind::Bat
        } else {
            LandingEntityKind::Living
        };
        let distance = self.fall_distance;
        let result = w.landing.fall_on(
            &mut super::super::landing::MobLanding {
                mob: self,
                w,
                level,
                events,
                pos,
            },
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            entity,
            distance,
        );
        // A block outside the landing registry falls back to the plain fall.
        if result.is_err() {
            self.cause_fall_damage_at(
                w.loop_context,
                level,
                distance,
                1.0,
                events,
                Some((w, pos)),
                LandingDamage::Fall,
            );
        }
    }
    pub(super) fn mod_block_fall(
        &self,
        level: &mut DamageLevel<'_>,
        contact: Option<(&MobWorld, [i32; 3])>,
        distance: f64,
        damage: f32,
    ) -> f32 {
        contact.map_or(damage, |(w, p)| {
            crate::block_contact::fall(
                level,
                crate::block_contact::Contact {
                    entity: self.id as i32,
                    kind: &self.kind.id,
                    state: w.world.block(p[0], p[1], p[2]),
                    position: horizon_core::position::BlockPos::new(p[0], p[1], p[2]),
                },
                distance,
                damage,
            )
        })
    }
    /// `LivingEntity.causeFallDamage`: a fall of `distance` blocks at `modifier`
    /// (its own landing, or a vehicle's passed on by `propagateFallToPassengers`)
    /// brings the species' sounds and reactions, the damage, and the fall
    /// handed to whoever rides it. `AbstractHorse.causeFallDamage` hurts the
    /// horse first and passes the fall on only when it was hurt.
    pub fn cause_fall_damage_from(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
        events: &mut Vec<MobEvent>,
    ) {
        self.cause_fall_damage_at(context, level, distance, modifier, events, None, source);
    }
    /// `Entity.is(EntityTypeTags.FALL_DAMAGE_IMMUNE)`, from the tag the level loaded: a world's
    /// data packs' over the game's own. `Flags::fall_immune` answers without that tag, and for
    /// a mod's type, which also has its template's answer.
    pub(in crate::mobs) fn fall_immune(&self, items: Option<&crate::items::Items>) -> bool {
        const TAG: &str = "minecraft:fall_damage_immune";
        let id = &self.kind.id;
        match items.and_then(|items| items.entity_type_tags.get(TAG)) {
            Some(members) => {
                members.contains(id) || !id.starts_with("minecraft:") && self.kind.flags.fall_immune
            }
            None => self.kind.flags.fall_immune,
        }
    }
    /// True when the fall hurt (`causeFallDamage`'s result).
    pub(in crate::mobs) fn cause_fall_damage_at(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        distance: f64,
        modifier: f32,
        events: &mut Vec<MobEvent>,
        contact: Option<(&MobWorld, [i32; 3])>,
        source: LandingDamage,
    ) -> bool {
        // Breeze.causeFallDamage: a landing from higher than three blocks.
        if self.species() == super::super::Species::Breeze && distance > 3.0 {
            events.extend(self.play_sound("entity.breeze.land", 1.0, 1.0));
        }
        // Creeper.causeFallDamage: the fall swells the fuse, up to five ticks
        // short of exploding.
        if self.species() == super::super::Species::Creeper {
            self.swell = (self.swell + (distance * 1.5) as i32).min(self.max_swell - 5);
        }
        // AbstractHorse.causeFallDamage (llamas override it): a landing of more
        // than a block thuds, and the horse's fall makes no generic fall sound.
        // A client's copy of a mount it drives lands too, but `ClientLevel`
        // plays a mob's `playSound` nowhere (its excluded entity is the local
        // player, not the mob): the server's broadcast is what the rider hears.
        let thud = super::super::equine::is_equine(self.species())
            && !super::super::llama::is_llama(self.species());
        if thud && distance > 1.0 && !self.silent && !self.extra.client_side {
            let at = [self.position.x, self.position.y, self.position.z];
            let sound = if self.is_baby() {
                "entity.baby_horse.land"
            } else {
                "entity.horse.land"
            };
            events.push(MobEvent::Sound(sound, at, 0.4, 1.0));
        }
        // AbstractHorse.causeFallDamage hurts the horse first and passes the fall
        // on to its riders only when it was hurt.
        let horse = super::super::equine::is_equine(self.species());
        // The impulse context caps the fall: only the part below the impact
        // point counts, a landing at or below it ends the context at once,
        // and past the grace the context is dropped before the fall counts
        // whole (`LivingEntity.causeFallDamage`).
        let mut distance = distance;
        if let Some(impact) = self.impulse_impact_pos {
            let below = impact.y - self.position.y;
            if distance > below {
                distance = below;
            }
            if distance <= 0.0 {
                self.reset_impulse();
            } else {
                self.try_reset_impulse();
            }
        }
        // `Block.fallOn` is told the fall as it was before the mods' changes.
        let landed = distance;
        let mut modifier = modifier;
        if !horse {
            let mut cancel = false;
            crate::landing::native_living_fall(
                context,
                self.id,
                &self.kind.id,
                &mut distance,
                &mut modifier,
                &mut cancel,
            );
            if cancel {
                self.mod_block_fall(level, contact, landed, 0.0);
                return false;
            }
        }
        // Entity.causeFallDamage: nothing happens to a fall immune entity, nor
        // to those on it.
        if self.fall_immune(level.items()) {
            self.mod_block_fall(level, contact, landed, 0.0);
            return false;
        }
        let power = distance + 1.0e-6 - self.safe_fall_distance();
        let mut damage = (power * f64::from(modifier) * self.kind.fall_damage_multiplier).floor();
        // Frog.calculateFallDamage: five points less than the base damage;
        // Goat.calculateFallDamage: ten, so a long jump down a ledge is safe.
        match self.species() {
            super::super::Species::Frog => damage -= 5.0,
            super::super::Species::Goat => damage -= 10.0,
            _ => {}
        }
        let damage = f64::from(self.mod_block_fall(level, contact, landed, damage as f32));
        // LivingEntity.causeFallDamage lets the riders fall first.
        if !horse {
            self.fall_to_passengers(distance, modifier, source, events);
        }
        if damage > 0.0 {
            // A fall that hurt ends the impulse context, as a landing at or
            // below the impact point does above.
            self.reset_impulse();
            // Llama.causeFallDamage: shorter damaging falls play the block
            // sound but do not hurt the llama or its riders.
            if super::super::llama::is_llama(self.species()) && distance < 6.0 {
                self.block_fall_sound(contact, events);
                return true;
            }
            // Monster.getFallSounds: the hostile pair.
            let monster = super::super::ai::is_monster(self.species());
            let sound = match (monster, damage > 4.0) {
                (true, true) => "entity.hostile.big_fall",
                (true, false) => "entity.hostile.small_fall",
                (false, true) => "entity.generic.big_fall",
                (false, false) => "entity.generic.small_fall",
            };
            // Horses thud and llamas make no generic fall sound; a client's
            // copy leaves every fall sound to the server's broadcast.
            if !horse && !self.extra.client_side && !self.silent {
                // LivingEntity.causeFallDamage's playSound: a hoglin's
                // generic fall on Hostile.
                events.push(self.played_sound(sound, 1.0, 1.0));
                self.block_fall_sound(contact, events);
            }
            let kind = match source {
                LandingDamage::Fall => super::super::DamageKind::Fall,
                LandingDamage::Stalagmite => super::super::DamageKind::Stalagmite,
            };
            self.damage(level, damage as f32, super::super::Damage::of(kind));
            if horse {
                self.fall_to_passengers(distance, modifier, source, events);
                self.block_fall_sound(contact, events);
            }
            return true;
        }
        false
    }
    /// `LivingEntity.playBlockFallSound`: the block 0.2 below the feet plays
    /// its fall sound at half its volume and three quarters of its pitch,
    /// unless the mob is silent or the block is air. A client's copy of a
    /// mount it drives leaves it to the server, as `ClientLevel` does.
    pub(super) fn block_fall_sound(
        &self,
        contact: Option<(&MobWorld, [i32; 3])>,
        events: &mut Vec<MobEvent>,
    ) {
        if self.silent || self.extra.client_side {
            return;
        }
        if let Some((w, _)) = contact {
            let pos = self.on_pos(0.2);
            let state = w.world.block(pos[0], pos[1], pos[2]);
            if !w.facts.is_air(state) {
                let sounds = w.block_sound_type(self, pos, state, mod_api::BlockSoundCause::Fall);
                // Through Entity.playSound: on the mob's source, not Blocks.
                events.push(self.played_sound_id(
                    std::borrow::Cow::Owned(sounds.fall.to_string()),
                    sounds.volume * 0.5,
                    sounds.pitch * 0.75,
                ));
            }
        }
    }
    /// `Entity.propagateFallToPassengers`: the game gives the fall to each
    /// passenger (`causeFallDamage`), a mob or a player, for this mob is
    /// borrowed here.
    pub(super) fn fall_to_passengers(
        &self,
        distance: f64,
        modifier: f32,
        source: LandingDamage,
        events: &mut Vec<MobEvent>,
    ) {
        if self.rider.is_some() || self.extra.rider.is_some() {
            events.push(MobEvent::FallToPassengers {
                mob: self.id,
                distance,
                modifier,
                source,
            });
        }
    }
}
