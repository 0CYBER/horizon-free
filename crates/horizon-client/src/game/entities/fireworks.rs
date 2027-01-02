//! Firework rockets (`FireworkRocketItem`, `FireworkRocketEntity`): launching
//! from a block face, boosting a gliding player, the 1.15 horizontal
//! acceleration and 0.04 lift, the flight-duration lifetime, explosion
//! damage with line of sight, and the client explosion (`createFireworks`).
use super::{Game, Hit, dragon::FightWho, item_draw::owner_at, view_vector};
use horizon_assets::item_model::DisplayContext;
use horizon_client::{
    block_entity_render::vertex_light,
    collisions::{PowderSnowSubject, SceneCollisions},
    health::Attack,
    items::ItemStack,
    mesher::Vertex,
    mobs::{Damage, Mob, Species, Who},
    particles::{ParticleOptions, ParticleType},
    projectiles::{Hit as ProjectileHit, ProjectileWorld},
    random_source,
    text::Text,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::RandomSource,
};

// The tests below reach it through `use super::*`.
#[cfg(test)]
use horizon_client::particles::FireworkExplosion;

pub(super) const FIREWORK_EXPLODE_EVENT: i8 = 17;

#[path = "fireworks/impact.rs"]
mod impact;

pub(super) use horizon_gameplay::fireworks::{Rocket, fireworks_of};
/// `damageAmount * (float)Math.sqrt((5.0 - this.distanceTo(target)) / 5.0)`
/// from the rocket at `from` to a target at `to`; `Entity.distanceTo` sums
/// the squared offsets in floats.
pub(super) fn blast_damage(damage: f32, from: Vec3, to: Vec3) -> f32 {
    let (x, y, z) = (
        (from.x - to.x) as f32,
        (from.y - to.y) as f32,
        (from.z - to.z) as f32,
    );
    let distance = f64::from(x * x + y * y + z * z).sqrt() as f32;
    damage * ((5.0 - f64::from(distance)) / 5.0).sqrt() as f32
}
/// `FireworkRocketEntity(Level, double, double, double, ItemStack)`, after the UUID:
/// the motion's two triangles, then the lifetime's two `nextInt`s, all from `random`.
fn rocket_draws(random: &mut horizon_core::random::LegacyRandom, flight: u8) -> (Vec3, i32) {
    let tri = |r: &mut horizon_core::random::LegacyRandom| r.triangle(0.0, 0.002297);
    let velocity = Vec3::new(tri(random), 0.05, tri(random));
    let lifetime = 10 * (1 + i32::from(flight))
        + random.next_int_bound(6).unwrap_or(0)
        + random.next_int_bound(7).unwrap_or(0);
    (velocity, lifetime)
}
impl Game<'_> {
    /// `Entity.doWaterSplashEffect` of a rocket moving at `velocity`: the
    /// splash sound and particles (from a stand-in for the rocket's own
    /// random, as a dropped item's), then SPLASH.
    fn rocket_splash(&mut self, r: &Rocket, velocity: Vec3) {
        let seed = i64::from(r.id)
            .wrapping_mul(0x5DEECE66D)
            .wrapping_add(i64::from(r.life));
        let mut random = horizon_core::random::LegacyRandom::new(seed);
        let mut splashes = Vec::new();
        let mut push = |s| splashes.push(s);
        horizon_client::entities::water_splash_effect(
            r.position,
            velocity,
            0.25,
            &mut random,
            &mut push,
        );
        for splash in splashes {
            self.apply_item_splash(splash);
        }
        let at = [r.position.x, r.position.y, r.position.z];
        self.projectile_own_event("minecraft:splash", r.owner, r.guest, at, None);
    }
    /// `FireworkRocketEntity.tick` applies block effects before the fall
    /// check. Restoring the flight velocity undoes a bubble column's push.
    fn rocket_moved(
        &mut self,
        r: &mut Rocket,
        (from, wanted, moved): (Vec3, Vec3, Vec3),
        in_water: bool,
        in_lava: bool,
    ) {
        let original = horizon_client::entities::move_applies(wanted, moved).then_some(wanted);
        if r.on_ground {
            self.body_steps_on_ore(r.position, r.support.supporting_block);
        }
        let (world, facts) = (&self.world, self.res.facts());
        let (registry, collision) = (&self.pack.assets.registry, self.collision);
        let mut tops = Vec::new();
        let dims = r.dims();
        let rocket = |p| Rocket::bounds_for_dims(p, dims);
        let effects = horizon_client::falling_block::Effects {
            bounds: rocket,
            from,
            to: r.position,
            original,
        };
        let applied = horizon_client::falling_block::apply_effects_from_blocks_of(
            effects,
            &mut r.velocity.clone(),
            &mut r.fall_distance,
            &mut tops,
            |p| {
                use horizon_client::falling_block::Inside;
                match &*facts.get(world.block(p.x, p.y, p.z)).name {
                    "minecraft:cobweb" => Inside::Cobweb,
                    "minecraft:powder_snow" => Inside::PowderSnow,
                    _ => horizon_client::motion::bubble_column_at(
                        world, registry, facts, collision, p,
                    )
                    .map_or(Inside::Nothing, Inside::BubbleColumn),
                }
            },
        );
        if let Some(multiplier) = applied.stuck {
            r.stuck = multiplier;
        }
        for pos in tops {
            self.bubble_column_particles(pos);
        }
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        r.fall_distance = self.fall_after_move(
            r.fall_distance,
            horizon_world::entity_move::MovementRecord {
                from,
                to: r.position,
                original,
            },
            rocket,
            in_water,
            in_lava,
        );
        if r.on_ground {
            if r.fall_distance > 0.0 {
                // Block.fallOn, then HIT_GROUND.
                self.non_living_fall_on(
                    r.id,
                    r.position,
                    r.bounds(),
                    r.support.supporting_block,
                    r.fall_distance,
                );
                let p = r.position;
                let state = self.landing_state(p, r.support.supporting_block);
                let at = [p.x, p.y, p.z];
                self.projectile_own_event(
                    "minecraft:hit_ground",
                    r.owner,
                    r.guest,
                    at,
                    Some(state),
                );
            }
            r.fall_distance = 0.0;
        }
    }
    /// A rocket built from `own`, the rocket's own random (`Entity.random`): the
    /// UUID, the motion and the lifetime draw from it in that order, and a rocket
    /// that is then shot (`Projectile.shoot`) goes on drawing from the same one.
    pub(super) fn new_rocket(
        &mut self,
        at: Vec3,
        stack: &ItemStack,
        attached: bool,
        own: &mut horizon_core::random::LegacyRandom,
    ) -> Rocket {
        let (flight, explosions) = fireworks_of(stack);
        // Entity.<init>: the id comes from the one counter at construction, the UUID
        // from the random's first two longs.
        let id = self.take_entity_id();
        self.persist
            .uuids
            .insert(id, horizon_client::save::insecure_uuid(own));
        let (velocity, lifetime) = rocket_draws(own, flight);
        Rocket {
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id,
            position: at,
            previous: at,
            velocity,
            life: 0,
            lifetime,
            explosions,
            attached,
            guest: None,
            owner: None,
            owner_uuid: None,
            left_owner: false,
            attached_to: None,
            angled: false,
            item: stack.clone(),
            random: horizon_core::random::EntityRandom::own(own.clone()),
            on_ground: false,
            support: Default::default(),
            horizontal_collision: false,
            has_been_shot: false,
            can_break: None,
            silent: false,
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            first_tick: true,
            fire_ticks: 0,
            last_deflected_by: None,
            size_answer: None,
        }
    }
    /// `FireworkRocketItem.useOn`: launch from the clicked point.
    pub(super) fn launch_firework(&mut self, hit: &Hit, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:firework_rocket"
            || use_on_passes(self.player.as_ref().is_some_and(|p| p.fall_flying))
        {
            return false;
        }
        let at = Vec3::new(
            hit.point[0] + f64::from(hit.face[0]) * 0.15,
            hit.point[1] + f64::from(hit.face[1]) * 0.15,
            hit.point[2] + f64::from(hit.face[2]) * 0.15,
        );
        let mut rocket = self.new_rocket(at, stack, false, &mut random_source::entity());
        rocket.owner = Some(Who::Player);
        rocket.guest = self.lan_acting;
        rocket.owner_uuid = self.player_uuid_of(rocket.guest);
        let id = rocket.id;
        self.rockets.push(rocket);
        // `Projectile.spawnProjectile`: the stack's `projectile_spawned` enchantment effects.
        self.apply_on_projectile_spawned(id, stack);
        if !self.creative {
            self.consume_held();
        }
        // `ItemStack.useOn` awards ITEM_USED for `FireworkRocketItem.useOn`'s SUCCESS.
        self.award_stat("used", "minecraft:firework_rocket", 1);
        self.swing_arm();
        true
    }
    /// A rocket shot at an angle (`DATA_SHOT_AT_ANGLE`): out of a dispenser
    /// (`FireworkRocketItem.asProjectile`) or a crossbow.
    ///
    /// `shoot` gives the shot's velocity from the rocket's own random, after the
    /// constructor's draws (`asProjectile`, then `spawnProjectileUsingShoot`).
    pub(super) fn launch_angled_rocket(
        &mut self,
        at: Vec3,
        stack: &ItemStack,
        owner: Option<Who>,
        shoot: impl FnOnce(&mut horizon_core::random::EntityRandom) -> Vec3,
    ) {
        let mut own = horizon_core::random::EntityRandom::own(random_source::entity());
        let mut rocket = self.new_rocket(at, stack, false, &mut own);
        // Shoot from the rocket's own random (copied out of `own` after the
        // constructor's draws), so the shot's spread and any spawned effect
        // draw from the one continuing sequence, as on the entity itself.
        rocket.velocity = shoot(&mut rocket.random);
        rocket.turn_to_shot();
        rocket.angled = true;
        rocket.owner = owner;
        rocket.guest = self.lan_acting.filter(|_| owner == Some(Who::Player));
        if owner == Some(Who::Player) {
            rocket.owner_uuid = self.player_uuid_of(rocket.guest);
        }
        let id = rocket.id;
        self.rockets.push(rocket);
        // `Projectile.spawnProjectileUsingShoot` runs the same spawned effects.
        self.apply_on_projectile_spawned(id, stack);
    }
    /// `Entity.getHandHoldingItemAngle(Items.FIREWORK_ROCKET)` for the local
    /// player: half a block out towards the hand holding the rocket while
    /// gliding, zero otherwise. A rocket only in the offhand is in the arm
    /// opposite the main one.
    fn rocket_hand_angle(&self) -> [f64; 3] {
        if !self.player.as_ref().is_some_and(|p| p.fall_flying) {
            return [0.0; 3];
        }
        let is_rocket =
            |s: Option<&ItemStack>| s.is_some_and(|s| &*s.item == "minecraft:firework_rocket");
        let main = self.stack_in(self.selected);
        let offhand_only = is_rocket(self.offhand.as_ref()) && !is_rocket(main);
        Self::hand_angle(self.yaw, offhand_only == self.settings.main_hand_left)
    }
    /// `Entity.getHandHoldingItemAngle`'s offset for a player turned to `yaw`
    /// holding the item in its right arm or its left.
    fn hand_angle(yaw: f32, right: bool) -> [f64; 3] {
        let v = view_vector(yaw + if right { 80.0 } else { -80.0 }, 0.0);
        [v[0] * 0.5, v[1] * 0.5, v[2] * 0.5]
    }
    /// `FireworkRocketEntity.tick` for a rocket attached to the local player:
    /// a glide is boosted towards the look, and the rocket sits at the rocket
    /// hand with the player's motion.
    pub(super) fn follow_own_player(&mut self, r: &mut Rocket) {
        let hand = self.rocket_hand_angle();
        // getLookAngle reads Mth's float sine table, as the server does; the
        // f64 sin/cos of super::view_vector drift the boost off the server's
        // path and trip the movement check while gliding under a rocket.
        let look = self.movement_trig().view_vector(self.pitch, self.yaw);
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if p.fall_flying {
            let m = p.velocity;
            p.velocity = Vec3::new(
                m.x + look.x * 0.1 + (look.x * 1.5 - m.x) * 0.5,
                m.y + look.y * 0.1 + (look.y * 1.5 - m.y) * 0.5,
                m.z + look.z * 0.1 + (look.z * 1.5 - m.z) * 0.5,
            );
        }
        r.position = p.position.add_vector(Vec3::new(hand[0], hand[1], hand[2]));
        r.velocity = p.velocity;
    }
    /// The trail (`FireworkRocketEntity.tick` on a client): a spark each tick
    /// at the rocket, drifting against its motion.
    pub(super) fn rocket_spark(&mut self, r: &Rocket) {
        let g = |g: &mut horizon_core::random::LegacyRandom| g.next_gaussian() * 0.05;
        let v = [
            g(&mut self.world.random),
            -r.velocity.y * 0.5,
            g(&mut self.world.random),
        ];
        let at = [r.position.x, r.position.y, r.position.z];
        self.particles
            .add(&ParticleOptions::simple(ParticleType::Firework), at, v);
    }
    /// `FireworkRocketItem.use` while gliding: drop the player's leads, then a
    /// rocket attached to the player.
    pub(super) fn boost_firework(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:firework_rocket"
            || !self.player.as_ref().is_some_and(|p| p.fall_flying)
        {
            return false;
        }
        // Server path of `use`: `dropAllLeashConnections(null)`, and when that
        // drops anything `playSound(null, player, LEAD_BREAK, NEUTRAL, 1, 1)`.
        // The entity overload follows the player and excludes nobody, including
        // the guest whose action is running while its hub is swapped out.
        if self.drop_all_leash_connections() {
            self.play_player_bound_sound("minecraft:item.lead.break", 6, 1.0, 1.0, false);
        }
        let at = self.player.as_ref().map_or(Vec3::ZERO, |p| p.position);
        let mut rocket = self.new_rocket(at, stack, true, &mut random_source::entity());
        rocket.owner = Some(Who::Player);
        rocket.guest = self.lan_acting;
        rocket.owner_uuid = self.player_uuid_of(rocket.guest);
        let id = rocket.id;
        self.rockets.push(rocket);
        // `Projectile.spawnProjectile`: the stack's `projectile_spawned` enchantment effects.
        self.apply_on_projectile_spawned(id, stack);
        if !self.creative {
            self.consume_held();
        }
        self.award_stat("used", "minecraft:firework_rocket", 1);
        self.swing_arm();
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_elytra_boost(player, &name);
        }
        true
    }
    /// `FireworkRocketEntity.tick` on a client for a rocket attached to
    /// another entity: at the rocket hand of a gliding player
    /// (`getHandHoldingItemAngle`), else at its feet, with its motion. The
    /// glide boost isn't applied to the copy: a server sends its motion and
    /// position, and this client has no `RemotePlayer.lerpMotion` to blend it in.
    pub(super) fn follow_holder(r: &mut Rocket, m: &Mob) {
        let hand = if m.extra.fall_flying && &*m.kind.id == "minecraft:player" {
            let is_rocket = |id: Option<&str>| id == Some("minecraft:firework_rocket");
            let offhand_only =
                is_rocket(m.extra.off_hand_id()) && !is_rocket(m.extra.main_hand_id());
            Self::hand_angle(m.yaw, offhand_only == m.main_arm_left())
        } else {
            [0.0; 3]
        };
        r.position = m.position.add_vector(Vec3::new(hand[0], hand[1], hand[2]));
        // A vanilla server sends a gliding entity's motion every update
        // (`ServerEntity.sendChanges`), but Horizon's LAN and dedicated
        // servers send a player's only when it needs a sync, so this copy's
        // stays zero (#16260): then the holder's step this tick stands in.
        r.velocity = if m.velocity == Vec3::ZERO {
            Vec3::new(
                m.position.x - m.previous.x,
                m.position.y - m.previous.y,
                m.position.z - m.previous.z,
            )
        } else {
            m.velocity
        };
    }
    pub(in crate::game) fn tick_rockets(&mut self) {
        self.native_rocket_sizes();
        let targets = if self.rockets.is_empty() {
            Vec::new()
        } else {
            self.rocket_targets()
        };
        let ticking = self.entity_ticking_area();
        let hears_impacts = !self.rockets.is_empty() && self.native_hears_impacts();
        let mut i = 0;
        while i < self.rockets.len() {
            // ServerLevel.tick: only entities in entity-ticking chunks tick.
            let at = self.rockets[i].position;
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                self.rockets[i].previous = at;
                i += 1;
                continue;
            }
            let join = self.rockets[i].join;
            let mut r = self.rockets.extract(join).unwrap();
            #[cfg(feature = "state-digest")]
            self.trace_dispatch(&r, false);
            r.previous = r.position;
            // Entity.baseTick's setOldRot: where updateRotation eases from.
            let mut old_rotation = r.rotation;
            // Projectile.tick: the first tick posts the shot, with its owner.
            if !r.has_been_shot {
                let at = [r.position.x, r.position.y, r.position.z];
                self.projectile_shoot_event(r.owner, r.guest, at);
                r.has_been_shot = true;
            }
            // Projectile.tick: whether it has left its owner's root-vehicle
            // tree, before it moves (`checkLeftOwner`); until then none of
            // the tree can be hit (`Projectile.canHitEntity`).
            let mut ridden = Vec::new();
            if !r.left_owner {
                let owner = self.rocket_owner(&r);
                let (who, boxes) = self.thrown_ridden(owner, &targets);
                r.left_owner = super::potions::thrown_left_owner(&boxes, r.position, r.velocity);
                ridden = who;
            }
            // Entity.baseTick: currents and the entry splash happen here.
            // A free rocket uses this fluid sample for its fall after moving.
            let before = r.velocity;
            let (water, lava, _) = horizon_client::entities::update_entity_fluids(
                r.bounds(),
                r.position,
                r.position.y + f64::from(0.2125_f32),
                &mut r.velocity,
                &self.world,
                &self.res.motion().fluids,
                &self.loop_context,
            );
            if water > 0.0 && !r.was_touching_water && !r.first_tick {
                self.rocket_splash(&r, before);
            }
            r.was_touching_water = water > 0.0;
            r.first_tick = false;
            // `Entity.baseTick`: fire counts down a tick, and water clears it.
            if water > 0.0 {
                r.fire_ticks = r.fire_ticks.min(0);
            } else if r.fire_ticks > 0 {
                r.fire_ticks -= 1;
            }
            let skip: &[Who] = if r.left_owner { &[] } else { &ridden };
            let mut hit = ProjectileHit::None;
            if r.attached
                && let Some(conn) = r.guest
            {
                // A guest's rocket follows them; their own client boosts them.
                let guest = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guests.iter().find(|g| g.conn == conn));
                if let Some(g) = guest {
                    r.position = Vec3::new(g.position[0], g.position[1], g.position[2]);
                }
            } else if r.attached {
                self.follow_own_player(&mut r);
                hit = self.rocket_struck(&targets, &r, r.velocity, skip);
            } else {
                // getHitResultOnMoveVector before the move.
                hit = self.rocket_struck(&targets, &r, r.next_motion(), skip);
                let mut scene = SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: Some(PowderSnowSubject::falling(r.fall_distance)),
                };
                if let Some(flight) = r.free_flight(&mut scene, &self.loop_context) {
                    self.rocket_moved(&mut r, flight, water > 0.0, lava > 0.0);
                }
            }
            self.entity_powder_snow_particles(
                r.previous,
                r.position,
                r.bounds(),
                r.velocity,
                false,
            );
            // One that can go off below may be gone before the entities'
            // contacts run.
            if !r.attached && (!matches!(hit, ProjectileHit::None) || r.life >= r.lifetime) {
                self.leaving_body_contacts(super::block_ticks::BodyContact::of(&r));
            }
            // hitTargetOrDeflectSelf on an entity: a breeze turns it back
            // (ProjectileDeflection.REVERSE), anything else sets it off.
            // onHitBlock: only a rocket with explosions (hasExplosion) goes
            // off on a block; a plain one flies on to its lifetime. Either
            // way the block reacts (Projectile.onHitBlock), after the blast.
            let mut burst = false;
            let deflector = match hit {
                ProjectileHit::Entity {
                    who: Who::Mob(id), ..
                } if self
                    .mobs
                    .iter()
                    .any(|m| m.id == id && m.species() == Species::Breeze) =>
                {
                    Some(id)
                }
                _ => None,
            };
            if let Some(id) = deflector {
                // `hitTargetOrDeflectSelf`: `REVERSE` (one draw from the
                // rocket's random, the yaw turning with it) turns this
                // rocket back once per deflector — `lastDeflectedBy` — and
                // a repeat hit on the same breeze neither deflects again
                // nor runs `onHit`; the rocket passes through. The breeze's
                // deflection plays its deflect sound as it turns it.
                if let Some(rotation) = r.deflect_reverse(id) {
                    r.rotation[0] += rotation;
                    old_rotation[0] += rotation;
                    let at = self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| [m.position.x, m.position.y, m.position.z]);
                    self.audio
                        .play("minecraft:entity.breeze.deflect", at, 1.0, 1.0);
                }
            } else {
                let Some((rocket, canceled)) = self.rocket_impact(i, r, hit, hears_impacts) else {
                    continue;
                };
                r = rocket;
                match hit {
                    ProjectileHit::Entity { at, .. } if !canceled => {
                        burst = true;
                        self.explode_rocket(&r);
                        let shot = self.rocket_shot(&r).hitter;
                        self.projectile_landed_by(
                            shot.id,
                            shot.owner,
                            shot.guest,
                            [at.x, at.y, at.z],
                        );
                    }
                    ProjectileHit::Block { pos, at, face } if !canceled => {
                        // `FireworkRocketEntity.onHitBlock` runs the block's `entityInside`
                        // first: of the blocks a rocket hits, powder snow holds it.
                        let state = self.world.block(pos[0], pos[1], pos[2]);
                        if let Some(stuck) = horizon_client::projectiles::stuck_speed_of(
                            &self.res.facts().get(state).name,
                        ) {
                            r.stuck = stuck;
                            r.fall_distance = 0.0;
                        }
                        burst = !r.explosions.is_empty();
                        let shot = self.rocket_shot(&r);
                        if burst {
                            self.explode_rocket(&r);
                            let nbt = |g: &mut Self| Some(g.rocket_nbt(&r));
                            self.rocket_block_reaction(&shot, &nbt, pos, at, face);
                        } else {
                            let id = r.id;
                            let Some(rocket) = self.with_rocket_listed(i, r, |g| {
                                let nbt = |g: &mut Self| {
                                    g.command_target_nbt(super::commands::Target::Rocket(id))
                                };
                                g.rocket_block_reaction(&shot, &nbt, pos, at, face);
                            }) else {
                                continue;
                            };
                            r = rocket;
                        }
                    }
                    _ => {}
                }
            }
            r.update_rotation(old_rotation);
            let at = [r.position.x, r.position.y, r.position.z];
            if r.life == 0 && !r.silent {
                self.audio.play(
                    "minecraft:entity.firework_rocket.launch",
                    Some(at),
                    3.0,
                    1.0,
                );
            }
            r.life += 1;
            self.rocket_spark(&r);
            if burst || r.life > r.lifetime {
                if !burst {
                    self.explode_rocket(&r);
                }
                self.rockets.retire_extracted(r.id, r.join);
                continue;
            }
            let (id, from, to) = (r.id, r.previous, r.position);
            self.rockets.put_back(i, r);
            self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            i = self
                .rockets
                .iter()
                .position(|rocket| rocket.id == id)
                .map_or(i, |index| index + 1);
        }
    }
    /// `FireworkRocketEntity.explode` and `dealExplosionDamage`.
    fn explode_rocket(&mut self, r: &Rocket) {
        let at = [r.position.x, r.position.y, r.position.z];
        // FireworkRocketEntity.explode broadcasts before discard. Send now:
        // tick_lan removes missing tracked entities before flushing effects.
        if r.id != 0
            && let Some(host) = &self.lan
        {
            host.hub.entity_event(r.id as i32, FIREWORK_EXPLODE_EVENT);
        }
        // `this.gameEvent(GameEvent.EXPLODE, this.getOwner())`, before the blast.
        self.rocket_explode_event(r.owner, r.guest, at);
        if !r.explosions.is_empty() {
            let damage = 5.0 + r.explosions.len() as f32 * 2.0;
            let from = r.position;
            // `attachedToEntity` takes the full damage, a guest as well; every
            // other player in range and in sight takes the blast.
            let boosted = r.guest.filter(|_| r.attached);
            // Resolve the shooter before swapping in a victim. The rocket
            // remains the direct entity even when its owner has left.
            let shooter = (|| {
                let conn = self.rocket_player(r)?;
                let id = self.player_entity_id_by_connection(conn)?;
                let guest = conn.and_then(|conn| self.lan.as_ref()?.hub.guest(conn));
                let name = guest.map_or_else(
                    || self.player_display_name(),
                    |g| self.player_text(&g.name, g.uuid),
                );
                let team = self
                    .score
                    .board
                    .players_team(guest.map_or_else(|| self.acting_player_name(), |g| &g.name));
                Some((id, name, team.cloned()))
            })();
            let attack = Attack {
                projectile: Some(r.id as i32),
                projectile_entity: Some(("minecraft:firework_rocket", at)),
                direct_nbt: self
                    .predicate_nbt(|g| Some(g.rocket_nbt(r)))
                    .map(std::sync::Arc::new),
                ..shooter
                    .as_ref()
                    .map_or_else(Attack::default, |(id, _, _)| self.attack_of(*id))
            };
            let hit_player = |g: &mut Self, attached: bool| {
                let refused = shooter
                    .as_ref()
                    .is_some_and(|(_, _, team)| !g.player_may_harm(g.player_team(), team.as_ref()));
                let attacker = shooter
                    .as_ref()
                    .map(|(id, name, _)| (*id as u32, name.clone()));
                let saved = std::mem::replace(&mut g.combat.projectile_attacker, attacker);
                let old = std::mem::replace(&mut g.combat.refuse_player_hit, refused);
                if attached {
                    g.rocket_hurt_player(from, damage, &attack);
                } else {
                    g.rocket_blast_player(from, damage, &attack);
                }
                g.combat.refuse_player_hit = old;
                g.combat.projectile_attacker = saved;
            };
            hit_player(self, r.attached && boosted.is_none());
            if let Some(conn) = boosted {
                self.as_guest(conn, |g| hit_player(g, true));
            }
            // Every other player in the level (LAN guests, the players of a
            // server thread), each swapped in as the player.
            let guests: Vec<u32> = self.lan.as_ref().map_or_else(Vec::new, |host| {
                host.hub
                    .guests
                    .iter()
                    .filter(|g| host.hub.here(g) && Some(g.conn) != boosted)
                    .map(|g| g.conn)
                    .collect()
            });
            for conn in guests {
                self.as_guest(conn, |g| hit_player(g, false));
            }
            let hits: Vec<(u32, f32)> = {
                let world = self.mob_world_base(&[]);
                self.mobs
                    .iter()
                    .filter_map(|m| {
                        let d2 = (m.position.x - from.x).powi(2)
                            + (m.position.y - from.y).powi(2)
                            + (m.position.z - from.z).powi(2);
                        // Line of sight to the feet or the middle of the mob.
                        let sees = d2 <= 25.0
                            && (0..2).any(|step| {
                                let to = Vec3::new(
                                    m.position.x,
                                    m.position.y + f64::from(m.height()) * 0.5 * f64::from(step),
                                    m.position.z,
                                );
                                world.clear_between(from, to, false)
                            });
                        sees.then(|| (m.id, blast_damage(damage, from, m.position)))
                    })
                    .collect()
            };
            // damageSources().fireworks(this, getOwner()): a guest's rocket
            // hurts as theirs, and the mobs it hit answer to them.
            let owner = r.owner;
            if let Some(conn) = r.guest.filter(|_| owner.is_some()) {
                let ran = self
                    .as_guest(conn, |g| g.rocket_hurt_mobs(r.id, &hits, owner, at))
                    .is_some();
                if ran
                    && let Some(host) = self.lan.as_ref()
                    && host
                        .hub
                        .guest(conn)
                        .is_some_and(|guest| guest.participates_online())
                {
                    for (id, _) in &hits {
                        if self.mobs.iter().any(|m| m.id == *id) {
                            self.bind_mob_attacker(*id, Some(conn));
                        }
                    }
                }
                if !ran {
                    self.rocket_hurt_mobs(r.id, &hits, None, at);
                }
            } else {
                self.rocket_hurt_mobs(r.id, &hits, owner, at);
            }
            // The dragon is a living entity of its own, not one of `mobs`.
            let reach = r.bounds().inflate(Vec3::new(5.0, 5.0, 5.0));
            let by = (owner == Some(Who::Player)).then(|| {
                r.guest
                    .map_or_else(|| self.acting_player(), FightWho::Guest)
            });
            self.each_dragon(None, |game, _| {
                game.rocket_blast_dragon(from, damage, reach, by)
            });
        }
        let camera = self.eye_position().unwrap_or(at);
        let v = [r.velocity.x, r.velocity.y, r.velocity.z];
        self.particles
            .fireworks(at, v, r.explosions.clone(), camera, !r.silent);
        self.native_firework_explode(r.id, at, r.explosions.len());
    }
    /// `FireworkRocketEntity.explode`'s game event: EXPLODE at the rocket, from
    /// its owner (`Projectile.getOwner`), a guest's rocket as theirs.
    fn rocket_explode_event(&mut self, mut owner: Option<Who>, guest: Option<u32>, at: [f64; 3]) {
        if let Some(conn) = guest.filter(|conn| self.lan_acting != Some(*conn)) {
            let posted = self
                .as_guest(conn, |g| {
                    let ctx = g.who_context(owner, None);
                    g.post_game_event("minecraft:explode", at, ctx);
                })
                .is_some();
            if posted {
                return;
            }
            // An owner who left cannot resolve to the host: no source entity.
            owner = None;
        }
        let ctx = self.who_context(owner, None);
        self.post_game_event("minecraft:explode", at, ctx);
    }
    fn rocket_hurt_mobs(
        &mut self,
        rocket: u32,
        hits: &[(u32, f32)],
        attacker: Option<Who>,
        at: [f64; 3],
    ) {
        let mut attack =
            attacker.map_or_else(Default::default, |who| self.attack_of_who(Some(who)));
        attack.projectile = Some(rocket as i32);
        for &(id, amount) in hits {
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                let hurt = m.damage(
                    crate::game::entity::damage_level_of!(self, &attack),
                    amount,
                    Damage::fireworks(attacker, at),
                );
                self.settle_creaking_hurt(id);
                // LivingEntity.hurtServer: a player's rocket makes them the
                // last player to hurt it (`setLastHurtByPlayer`), so its death
                // message names them and their item.
                if hurt && attacker == Some(Who::Player) {
                    self.remember_mob_player_credit(id);
                }
            }
        }
    }
    /// The player who shot `r`, by the connection of a guest: from its
    /// `Who::Player` owner, else the saved UUID of a player in this level.
    fn rocket_player(&self, r: &Rocket) -> Option<Option<u32>> {
        use super::commands::Target;
        match r.owner {
            Some(Who::Player) => return Some(r.guest),
            Some(Who::Mob(_)) => return None,
            None => {}
        }
        let uuid = horizon_client::lan::playerdata::ints_uuid(r.owner_uuid?);
        let target = self.target_by_uuid(uuid)?;
        if self.target_level(target) != self.dim {
            return None;
        }
        match target {
            Target::Player => Some(None),
            Target::Guest(conn) => Some(Some(conn)),
            _ => None,
        }
    }
    /// The owner as `rocket_targets` names it: a guest by their entity id.
    fn rocket_owner(&self, r: &Rocket) -> Option<Who> {
        self.shooter_who(r.owner, r.guest)
    }
    /// `Projectile.getOwner` as a target's `Who`: a guest's `Who::Player`
    /// (kept with the connection that shot it) is their entity, not the host.
    pub(super) fn shooter_who(&self, owner: Option<Who>, guest: Option<u32>) -> Option<Who> {
        let owner = owner?;
        let Some(conn) = guest.filter(|_| owner == Who::Player) else {
            return Some(owner);
        };
        let host = self.lan.as_ref()?;
        let g = host.hub.guests.iter().find(|g| g.conn == conn)?;
        Some(Who::Mob(g.entity_id as u32))
    }
    /// What a rocket can hit (`Projectile.canHitEntity`): living mobs, the
    /// dragon's parts and crystals, the player and the guests.
    fn rocket_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets: Vec<(Who, Aabb)> = self
            .mobs
            .iter()
            .filter(|m| m.alive())
            .map(|m| (Who::Mob(m.id), m.bounds()))
            .collect();
        if let Some(p) = self.player_view()
            && p.alive
            && !self.spectator()
        {
            targets.push((Who::Player, p.bounds));
        }
        targets.extend(
            self.special_targets()
                .into_iter()
                .map(|(id, b)| (Who::Mob(id), b)),
        );
        targets.extend(self.lan_projectile_targets());
        targets
    }
    /// `ProjectileUtil.getHitResultOnMoveVector`: the nearest target on the
    /// move, short of the block it clips (`ClipContext.Block.COLLIDER`), each
    /// box grown by `computeMargin` (`tickCount` is the rocket's life plus
    /// one); else that block.
    fn rocket_struck(
        &self,
        targets: &[(Who, Aabb)],
        r: &Rocket,
        motion: Vec3,
        skip: &[Who],
    ) -> ProjectileHit {
        let from = r.position;
        let mut to = from.add_vector(motion);
        let w = self.mob_world_base(&[]);
        let block = (super::creatures::ProjWorld {
            w: &w,
            targets: &[],
            border: Some(self.border.bounds()),
        })
        .clip_falling(from, to, r.fall_distance)
        .0;
        if let Some((at, ..)) = block {
            to = at;
        }
        let margin = (f64::from(r.life - 1) / 20.0).clamp(0.0, 0.3);
        targets
            .iter()
            .filter(|(who, _)| !skip.contains(who))
            .filter_map(|(who, b)| {
                let at = b
                    .inflate(Vec3::new(margin, margin, margin))
                    .clip(from, to)?;
                Some((*who, at, from.distance_squared(at)))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(who, at, _)| ProjectileHit::Entity { who, at })
            .or(block.map(|(at, pos, face)| ProjectileHit::Block { pos, face, at }))
            .unwrap_or(ProjectileHit::None)
    }
    /// FireworkRocketEntity.handleEntityEvent: use the synchronized item data.
    pub(super) fn remote_firework_explosion(&mut self, id: i32) {
        let camera = self.eye_position();
        if let Some(r) = self.rockets.iter().find(|r| r.id == id as u32) {
            let at = [r.position.x, r.position.y, r.position.z];
            let v = [r.velocity.x, r.velocity.y, r.velocity.z];
            self.particles
                .fireworks(at, v, r.explosions.clone(), camera.unwrap_or(at), !r.silent);
        }
    }
    /// `FireworkRocketEntity.dealExplosionDamage` on a player that is not the rocket's
    /// `attachedToEntity`: within 5 blocks, when the rocket sees its feet or
    /// its middle (`ClipContext.Block.COLLIDER`, no fluids).
    fn rocket_blast_player(&mut self, from: Vec3, damage: f32, attack: &Attack) {
        // The splash query uses EntitySelector.NO_SPECTATORS. The attached
        // target is hurt directly, without that query's exclusion.
        if self.spectator() {
            return;
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let feet = p.position;
        let d2 = (feet.x - from.x).powi(2) + (feet.y - from.y).powi(2) + (feet.z - from.z).powi(2);
        if d2 > 25.0 {
            return;
        }
        let height = f64::from(p.dimensions.height);
        let sees = {
            let world = self.mob_world_base(&[]);
            (0..2).any(|step| {
                let to = Vec3::new(feet.x, feet.y + height * 0.5 * f64::from(step), feet.z);
                world.clear_between(from, to, false)
            })
        };
        if sees {
            self.rocket_hurt_player(from, blast_damage(damage, from, feet), attack);
        }
    }
    /// `hurtServer` with `damageSources().fireworks` from the rocket at
    /// `from`: the rocket is the direct entity (`attack` holds it), so the player is knocked away
    /// from it and the death message names it; creative and spectator
    /// players are immune.
    fn rocket_hurt_player(&mut self, from: Vec3, amount: f32, attack: &Attack) {
        // Ability, spectator and death refusals belong to hurtServer, after
        // its invulnerability observation (also for an attached target).
        // No mob ever owns a rocket.
        self.combat.projectile_owner = None;
        self.combat.rocket_hit = true;
        self.combat.projectile_direct =
            Some(Text::translate("entity.minecraft.firework_rocket", &[]));
        let at = [from.x, from.y, from.z];
        self.with_attack(attack.clone(), |g| {
            g.hurt_player_from(amount, Some(at), "minecraft:fireworks", Some(None), false)
        });
    }
    /// `FireworkEntityRenderer.submit`: the item (GROUND) facing the camera,
    /// lit at the rocket's light probe.
    pub(super) fn rocket_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Rocket, &mut Vec<Vertex>) + '_ {
        let orientation = glam::Mat4::from_quat(self.camera_orientation());
        // shouldRender: not while attached to an entity (`isAttachedToEntity`).
        move |r, out| {
            if r.attached || r.attached_to.is_some() {
                return;
            }
            // FireworkRocketEntity.shouldRenderAtSqrDistance: within 64 blocks;
            // EntityRenderer.shouldRender: its 0.25 box in the view.
            if !self.standing_entity_in_view(
                camera,
                super::entity_culling::at(r.previous),
                super::entity_culling::at(r.position),
                alpha,
                0.25,
                0.25,
                64.0,
                0.0,
            ) {
                return;
            }
            let p = glam::DVec3::new(
                r.previous.x + (r.position.x - r.previous.x) * alpha,
                r.previous.y + (r.position.y - r.previous.y) * alpha,
                r.previous.z + (r.position.z - r.previous.z) * alpha,
            );
            // getLightProbePosition: the eye, 0.85 of its 0.25 height.
            let light = vertex_light(self.world.light(
                p.x.floor() as i32,
                (p.y + 0.2125).floor() as i32,
                p.z.floor() as i32,
            ));
            self.mark_motion(out.len(), Self::MOTION_OBJECT | u64::from(r.id));
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    r.id,
                    "minecraft:firework_rocket",
                    alpha as f32,
                    super::entity_culling::at(r.previous),
                    super::entity_culling::at(r.position),
                )
                .turned(None, r.rotation)
                .aged(r.life as f32)
                .lit(light)
            }) {
                return;
            }
            // `updateForNonLiving`: GROUND, owned by the rocket.
            let owner = owner_at(p.to_array(), 0.0, "minecraft:firework_rocket");
            let state = self.resolve_item(&r.item, DisplayContext::Ground, Some(&owner), 0);
            if state.is_empty() {
                return;
            }
            let mut pose = glam::Mat4::from_translation((p - camera).as_vec3()) * orientation;
            if r.angled {
                pose *= glam::Mat4::from_rotation_z(std::f32::consts::PI)
                    * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                    * glam::Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2);
            }
            // Frame generation and temporal upscaling follow its own flight.
            self.mark_entity(out.len(), "minecraft:firework_rocket");
            self.submit_item_world(&state, pose, light, out);
        }
    }
}

/// `FireworkRocketItem.useOn` returns PASS while the player is fall flying,
/// leaving the boost to `use` (a guest's UseItemOn must not launch a rocket).
fn use_on_passes(fall_flying: bool) -> bool {
    fall_flying
}

#[cfg(test)]
#[path = "tests/fireworks_events_tests.rs"]
mod events_tests;

#[cfg(test)]
#[path = "tests/own_rocket_spark_tests.rs"]
mod own_spark_tests;

#[cfg(test)]
mod tests {

    /// `Projectile.shoot` turns a shot rocket to its motion at once.
    #[test]
    fn a_shot_rocket_starts_turned_to_its_motion() {
        use horizon_core::geometry::Vec3;
        let mut rocket = super::Rocket::remote(1, Vec3::ZERO, Vec3::new(0.0, 0.5, 0.0));
        rocket.turn_to_shot();
        assert!((rocket.rotation[1] - 90.0).abs() < 1e-3);
        let mut rocket = super::Rocket::remote(1, Vec3::ZERO, Vec3::new(1.0, 0.0, 1.0));
        rocket.turn_to_shot();
        assert!((rocket.rotation[0] - 45.0).abs() < 1e-4);
        assert!(rocket.rotation[1].abs() < 1e-4);
    }

    /// A rocket draws its UUID's two longs first, then the motion's two triangles
    /// (four doubles), then `nextInt(6)` and `nextInt(7)` for the lifetime, all from
    /// the one random. The expected values come from `java.util.Random` replayed
    /// outside the game: a rocket whose UUID draw were skipped would read 30, 22
    /// and 26 here.
    #[test]
    fn a_rockets_lifetime_follows_its_uuid_and_motion_draws() {
        use horizon_core::random::LegacyRandom;
        for (seed, flight, lifetime) in [
            (1, 1, 26),
            (12_345, 1, 26),
            (987_654_321, 1, 25),
            (1, 3, 46),
        ] {
            let mut own = LegacyRandom::new(seed);
            horizon_client::save::insecure_uuid(&mut own);
            assert_eq!(
                super::rocket_draws(&mut own, flight).1,
                lifetime,
                "seed {seed}"
            );
        }
    }

    /// A flying rocket's vertices carry its own id for frame generation's and a temporal
    /// upscaler's motion vectors (`Frame::entity_motion`), so the motion matched between
    /// two frames is its flight, not only the camera's.
    #[test]
    #[ignore = "daily"]
    fn a_flying_rocket_opens_a_motion_run_of_its_own() {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        use horizon_core::geometry::Vec3;

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        let res = loaded.resources;
        let mut game = super::Game::new(
            &res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        let camera = glam::DVec3::new(0.5, 64.0, 0.5);
        let start = Vec3::new(0.5, 64.0, 4.5);
        game.rockets
            .push(super::Rocket::remote(77, start, Vec3::ZERO));
        let id = super::Game::MOTION_OBJECT | 77;
        // One frame's motion runs: the rocket's vertices open a run under its own id, and
        // a camera-only run (id 0) closes it so nothing drawn after takes its motion.
        game.entity_motion.borrow_mut().clear();
        let mut out = Vec::new();
        game.joined_geometry(camera, 1.0, None, &mut out, &mut Vec::new());
        let marks = game.entity_motion.borrow().clone();
        let at = marks
            .iter()
            .position(|m| m.1 == id)
            .expect("the rocket's run");
        assert_eq!(
            marks[at].0, 0,
            "the run starts at the rocket's first vertex"
        );
        assert_eq!(marks.last(), Some(&(out.len() as u32, 0)));
    }

    #[test]
    fn use_on_passes_only_while_gliding() {
        assert!(super::use_on_passes(true));
        assert!(!super::use_on_passes(false));
    }

    /// `FireworkRocketItem.use` on the server, while fall-flying: a lead on a
    /// mob within the 32-block box drops as an item and one
    /// `minecraft:item.lead.break` follows the player on NEUTRAL, heard by the
    /// acting player too. A lead outside that box, or held for another player,
    /// stays. Standing still does neither.
    #[test]
    #[ignore = "daily"]
    fn a_gliding_firework_drops_leads_and_plays_lead_break() {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
        use horizon_client::mobs::{Mob, leash::Holder};
        use horizon_core::geometry::Vec3;

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let res = loaded.resources;
        let mut game = super::Game::new(
            &res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.to_path_buf(),
            )),
            None,
        )
        .unwrap();
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(10.5, 64.0, -3.25))
                .unwrap(),
        );
        let feet = {
            let p = game.player.as_ref().expect("a player").position;
            [p.x, p.y, p.z]
        };
        let kind = game
            .res
            .mob_types()
            .get("minecraft:cow")
            .expect("cow")
            .clone();
        // A server action keeps the guest identity while its hub is swapped out.
        game.lan_acting = Some(11);
        game.lan_acting_entity = Some(37);
        let me = game.acting_uuid();
        let someone_else = [me[0].wrapping_add(1), me[1], me[2], me[3]];
        let mut leashed = |id, at: Vec3, owner: [i32; 4]| {
            let mut mob = Mob::new(id, kind.clone(), at, 0.0);
            mob.extra.leash = Some(Holder::Player);
            mob.extra.leash_player = Some(owner);
            game.mobs.push(mob);
        };
        let here = Vec3::new(feet[0] + 1.0, feet[1], feet[2]);
        leashed(1, here, me);
        leashed(2, Vec3::new(feet[0] + 40.0, feet[1], feet[2]), me);
        leashed(3, here, someone_else);
        game.inventory[game.selected] = Some(super::ItemStack::new("minecraft:firework_rocket", 1));
        let stack = game.inventory[game.selected].clone().unwrap();
        game.audio.capture = Some(Vec::new());

        assert!(!game.boost_firework(&stack));
        assert_eq!(game.mobs[0].extra.leash, Some(Holder::Player));
        assert!(game.dropped.is_empty());
        assert!(game.audio.capture.as_ref().unwrap().is_empty());

        game.player.as_mut().unwrap().fall_flying = true;
        assert!(game.boost_firework(&stack));
        assert!(
            game.mobs[0].extra.leash.is_none(),
            "the mob on the lead comes free"
        );
        assert_eq!(game.mobs[1].extra.leash, Some(Holder::Player));
        assert_eq!(game.mobs[2].extra.leash, Some(Holder::Player));
        let leads: Vec<_> = game
            .dropped
            .iter()
            .filter(|d| &*d.stack.item == "minecraft:lead")
            .collect();
        assert_eq!(leads.len(), 1);
        let heard = game.audio.capture.take().unwrap_or_default();
        let snaps: Vec<_> = heard
            .iter()
            .filter(|s| s.event == "minecraft:item.lead.break")
            .collect();
        assert_eq!(snaps.len(), 1);
        let snap = snaps[0];
        assert_eq!((snap.position, snap.volume, snap.pitch), (feet, 1.0, 1.0));
        assert_eq!(
            snap.entity,
            Some(37),
            "the snap must follow the acting guest"
        );
        assert_eq!(snap.source, 6, "SoundSource.NEUTRAL");
        assert_eq!(snap.except_entity, None, "vanilla excludes no player");
        let (packet, range) =
            horizon_client::lan::containers::captured_sound_packet(snap, None, 42);
        let horizon_protocol::packets::play::Clientbound::SoundEntity(packet) = packet else {
            panic!("a firework lead snap must use the entity-bound packet");
        };
        assert_eq!((packet.id, packet.source, range), (37, 6, 16.0));
        assert_eq!(packet.sound.1.unwrap().0, "minecraft:item.lead.break");
    }
}
#[cfg(test)]
#[path = "fireworks/hit_attempt_tests.rs"]
mod hit_attempt_tests;
