//! Primed TNT, falling blocks, projectiles, tridents, firework rockets and
//! end crystals on a server's client (`ClientPacketListener.handleAddEntity`
//! and `handleSetEntityData`): the server simulates them, the client draws
//! them where it says and interpolates their moves.
use super::{FallStep, FallingBlock, Game, fireworks::fireworks_of};
use horizon_client::items::ItemStack;
use horizon_client::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};
use horizon_client::{
    collisions::SceneCollisions,
    particles::{ParticleOptions, ParticleType},
};
use horizon_core::{geometry::Vec3, position::BlockPos, random::RandomSource};
use horizon_protocol::entity_data::{Value, decode_optional_unsigned_int};
use horizon_world::registry::BlockStateId;

/// An `AreaEffectCloud` a server tracks: what its client tick reads.
pub(super) struct RemoteCloud {
    pub(super) id: u32,
    pub(super) at: [f64; 3],
    pub(super) radius: f32,
    waiting: bool,
    particle: ParticleOptions,
}

/// `AreaEffectCloud.DEFAULT_PARTICLE`: a white entity effect.
fn default_cloud_particle() -> ParticleOptions {
    ParticleOptions::colored(ParticleType::EntityEffect, [1.0; 4])
}

/// `AreaEffectCloud.setRadius`: the server keeps a cloud's radius between 0
/// and 32 (`MAX_RADIUS`). A client keeps a server's value in that range too,
/// NaN as 0: the radius counts the particles of every tick.
pub(super) fn cloud_radius(radius: f32) -> f32 {
    if radius.is_nan() {
        0.0
    } else {
        radius.clamp(0.0, 32.0)
    }
}

/// `AreaEffectCloud.clientTick`'s particles of a tick once it stopped
/// waiting: about one per square block of the disc, `ceil(PI * r * r)`.
fn cloud_particle_count(radius: f32) -> i32 {
    let radius = cloud_radius(radius);
    (std::f32::consts::PI * radius * radius).ceil() as i32
}

/// `AreaEffectCloud.clientTick`: while waiting, now and then two particles
/// near the middle; then about one per square block of the disc, drifting
/// (an entity effect stays still).
pub(super) fn cloud_client_tick(
    particles: &mut horizon_client::particles::ParticleEngine,
    at: [f64; 3],
    radius: f32,
    waiting: bool,
    particle: &ParticleOptions,
) {
    if waiting && particles.random().next_boolean() {
        return;
    }
    let (count, spread) = if waiting {
        (2, 0.2)
    } else {
        (cloud_particle_count(radius), cloud_radius(radius))
    };
    for _ in 0..count {
        let r = particles.random();
        let angle = r.next_float() * std::f32::consts::TAU;
        let distance = r.next_float().sqrt() * spread;
        let at = [
            at[0] + f64::from(angle.cos() * distance),
            at[1],
            at[2] + f64::from(angle.sin() * distance),
        ];
        let (options, velocity) = if particle.ty == ParticleType::EntityEffect {
            let default = waiting && r.next_boolean();
            let options = if default {
                default_cloud_particle()
            } else {
                particle.clone()
            };
            (options, [0.0; 3])
        } else if waiting {
            (particle.clone(), [0.0; 3])
        } else {
            let v = [
                (0.5 - r.next_double()) * 0.15,
                f64::from(0.01f32),
                (0.5 - r.next_double()) * 0.15,
            ];
            (particle.clone(), v)
        };
        // `addAlwaysVisibleParticle`.
        particles.add_with(&options, at, velocity, false, true);
    }
}

/// The projectile a type id names, as Horizon models it.
fn projectile_kind(kind: &str) -> Option<ProjectileKind> {
    Some(match kind {
        "minecraft:arrow" | "minecraft:spectral_arrow" => ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        "minecraft:snowball" => ProjectileKind::Snowball,
        "minecraft:ice_ball" => ProjectileKind::IceBall,
        "minecraft:egg" => ProjectileKind::Egg,
        "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
        "minecraft:small_fireball" => ProjectileKind::SmallFireball,
        "minecraft:fireball" => ProjectileKind::LargeFireball { power: 1 },
        "minecraft:dragon_fireball" => ProjectileKind::DragonFireball,
        "minecraft:llama_spit" => ProjectileKind::LlamaSpit,
        "minecraft:wind_charge" => ProjectileKind::WindCharge,
        "minecraft:breeze_wind_charge" => ProjectileKind::BreezeWindCharge,
        // Homing state stays on the server; the client interpolates its positions.
        "minecraft:shulker_bullet" => ProjectileKind::ShulkerBullet {
            target: Some(horizon_client::mobs::Who::Player),
            dir: None,
            steps: 0,
            delta: [0.0; 3],
            seed: 0,
        },
        "minecraft:wither_skull" => ProjectileKind::WitherSkull { dangerous: false },
        _ => ProjectileKind::Thrown(horizon_client::projectiles::thrown_type(kind)?),
    })
}

/// `ShulkerBullet.tick` on a server's client: only the server steers it, so
/// the client moves it by its motion and applies the effects of the blocks it
/// went through (`applyEffectsFromBlocks`): a bubble column pushes it. The
/// surface's particles are the server's to send (`sendBubbleColumnParticles`).
fn remote_bullet_tick(p: &mut Projectile, w: &impl ProjectileWorld) {
    p.set_old_pos_and_rot();
    p.age += 1;
    let from = p.position;
    p.position = p.position.add_vector(p.velocity);
    p.bubble_columns_along(w, from);
    p.bubble_surfaces.clear();
}

/// A server's client ticks a projectile itself: it flies on between the
/// tracker's updates (10 to 20 ticks apart) with its own gravity and drag,
/// and a block stops it there; only the server decides what it hits. Returns
/// the PORTAL sparks of an ender pearl that landed: `ThrownEnderpearl.onHit`
/// runs on the client too and draws them there, while the server's
/// `addParticle` sends nothing.
pub(super) fn remote_projectile_tick(
    p: &mut Projectile,
    w: &impl ProjectileWorld,
) -> Vec<([f64; 3], [f64; 3])> {
    if matches!(p.tick_remote(w).1, Hit::None) {
        return Vec::new();
    }
    p.velocity = Vec3::ZERO;
    if p.kind != ProjectileKind::EnderPearl {
        return Vec::new();
    }
    let at = p.position;
    ender_pearl_sparks(at, p.entity_random())
}

/// `ThrownEnderpearl.onHit`: 32 PORTAL particles at the impact, at
/// (x, y + nextDouble() * 2, z) with a speed of (nextGaussian, 0,
/// nextGaussian), drawn from the pearl's own random.
pub(in crate::game) fn ender_pearl_sparks(
    at: Vec3,
    random: &mut impl RandomSource,
) -> Vec<([f64; 3], [f64; 3])> {
    (0..32)
        .map(|_| {
            let position = [at.x, at.y + random.next_double() * 2.0, at.z];
            let speed = [random.next_gaussian(), 0.0, random.next_gaussian()];
            (position, speed)
        })
        .collect()
}

/// `Entity.getRandomX(0.5)` / `getRandomY` / `getRandomZ(0.5)` for a shulker
/// bullet (`EntityType.SHULKER_BULLET` is 0.3125 x 0.3125).
fn shulker_bullet_trail_at(at: Vec3, random: &mut impl RandomSource) -> [f64; 3] {
    const SIZE: f64 = 0.3125;
    [
        at.x + SIZE * (2.0 * random.next_double() - 1.0) * 0.5,
        at.y + SIZE * random.next_double(),
        at.z + SIZE * (2.0 * random.next_double() - 1.0) * 0.5,
    ]
}

/// `ClientPacketListener.handleSetEntityData`'s `Fireball.DATA_ITEM_STACK`:
/// the item the guest draws the fireball as, through `Fireball.setItem`; and
/// a throwable's `ThrowableItemProjectile.DATA_ITEM_STACK` (a snowball's,
/// an egg's, an ender pearl's, an experience bottle's or a mod thrown
/// type's), the stack its crumbs and drawing read. Another kind keeps none.
pub(super) fn remote_projectile_item(
    projectiles: &mut horizon_client::join_seq::JoinList<Projectile, false>,
    id: u32,
    stack: ItemStack,
) {
    let Some(i) = projectiles.iter().position(|p| p.id == id) else {
        return;
    };
    match projectiles[i].kind {
        ProjectileKind::Snowball
        | ProjectileKind::Egg
        | ProjectileKind::EnderPearl
        | ProjectileKind::ExperienceBottle
        | ProjectileKind::Thrown(_) => {
            // An empty stack puts the kind's own item back, not the one synced before.
            let empty = stack.count == 0 || &*stack.item == "minecraft:air";
            projectiles.update(i, |p| {
                if empty {
                    p.item = None;
                } else {
                    p.set_thrown_item(&stack);
                }
            });
        }
        _ if projectiles[i].kind.is_item_fireball() => {
            projectiles.update(i, |p| p.set_item(stack));
        }
        _ => {}
    }
}

/// `ClientPacketListener.handleProjectilePowerPacket`: the power a hurting
/// projectile (`AbstractHurtingProjectile`) accelerates by, found by id;
/// anything else is ignored.
pub(super) fn remote_projectile_power(
    projectiles: &mut horizon_client::join_seq::JoinList<Projectile, false>,
    id: i32,
    power: f64,
) {
    if let Some(i) = projectiles.iter().position(|p| p.id == id as u32)
        && projectiles[i].is_hurting()
    {
        projectiles.update(i, |p| p.acceleration = power);
    }
}

/// `AbstractHurtingProjectile.getTrailParticle`: smoke for every one of them
/// but the wind charges (no trail) and the dragon's fireball (its own).
pub(super) fn has_smoke_trail(kind: &ProjectileKind) -> bool {
    matches!(
        kind,
        ProjectileKind::SmallFireball
            | ProjectileKind::LargeFireball { .. }
            | ProjectileKind::WitherSkull { .. }
    )
}

impl Game<'_> {
    /// `Arrow.tick` and `SpectralArrow.tick` on a client: a tipped arrow
    /// sheds two entity-effect swirls in its colour while flying, one every
    /// fifth tick in a block; a spectral arrow an effect sparkle at its
    /// position while flying.
    fn arrow_effect_particles(&mut self) {
        let mut puffs: Vec<(Vec3, i32, u32)> = Vec::new();
        for p in &self.creatures.projectiles {
            let Some(a) = p.arrow.as_ref().filter(|_| p.is_arrow()) else {
                continue;
            };
            let at = p.position;
            if p.is_spectral_arrow() {
                if !p.stuck {
                    let options = ParticleOptions::simple(ParticleType::Effect);
                    self.particles.add(&options, [at.x, at.y, at.z], [0.0; 3]);
                }
                continue;
            }
            let count = match (p.stuck, a.in_ground_time % 5) {
                (true, 0) => 1,
                (true, _) => 0,
                (false, _) => 2,
            };
            puffs.push((at, a.effect_color, count));
        }
        for (at, color, count) in puffs {
            self.arrow_makeparticle(at, color, count);
        }
    }

    /// `Arrow.makeParticle`: `count` entity-effect swirls in `color` (an ARGB
    /// int, -1 for none) inside the arrow's 0.5 x 0.5 box.
    fn arrow_makeparticle(&mut self, at: Vec3, color: i32, count: u32) {
        // `EntityType.ARROW` is 0.5 x 0.5.
        const SIZE: f64 = 0.5;
        if color == -1 {
            return;
        }
        // ColorParticleOption.create(ENTITY_EFFECT, colour): ARGB as floats.
        let channel = |shift: u32| (color as u32 >> shift & 255) as f32 / 255.0;
        let options = ParticleOptions::colored(
            ParticleType::EntityEffect,
            [channel(16), channel(8), channel(0), channel(24)],
        );
        for _ in 0..count {
            // getRandomX(0.5), getRandomY, getRandomZ(0.5).
            let r = self.particles.random();
            let x = at.x + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            let y = at.y + SIZE * r.next_double();
            let z = at.z + SIZE * (2.0 * r.next_double() - 1.0) * 0.5;
            self.particles.add(&options, [x, y, z], [0.0; 3]);
        }
    }

    /// `Arrow.handleEntityEvent(0)`: a tipped arrow stuck for 600 ticks bursts
    /// into twenty particles in its colour. The server turns it into a plain
    /// arrow and does not send the colour again, so it stops here.
    pub(super) fn remote_arrow_puff(&mut self, id: u32) {
        let Some(i) = self.creatures.projectiles.iter().position(|p| p.id == id) else {
            return;
        };
        let Some((at, color)) = self.creatures.projectiles.update(i, |p| {
            let a = p.arrow.as_mut()?;
            Some((p.position, std::mem::replace(&mut a.effect_color, -1)))
        }) else {
            return;
        };
        self.arrow_makeparticle(at, color, 20);
    }

    /// `AbstractHurtingProjectile.createParticleTrail`: one smoke puff half a
    /// block above each position.
    pub(super) fn smoke_trails(&mut self, at: impl IntoIterator<Item = Vec3>) {
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in at {
            self.particles.add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }

    /// `DragonFireball.getTrailParticle`: dragon breath, where
    /// `createParticleTrail` puts every hurting projectile's trail.
    pub(super) fn dragon_breath_trails(&mut self) {
        let trail = ParticleOptions::simple(ParticleType::DragonBreath);
        let at: Vec<Vec3> = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| p.kind == ProjectileKind::DragonFireball)
            .map(|p| p.position)
            .collect();
        for p in at {
            self.particles.add(&trail, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
    }

    pub(super) fn throwable_bubbles(&mut self, at: Vec<([f64; 3], [f64; 3])>) {
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (position, speed) in at {
            for _ in 0..4 {
                self.particles.add(&bubble, position, speed);
            }
        }
    }

    /// `ShulkerBullet.tick` on a client: two `END_ROD` particles in its
    /// 0.3125 box (`getRandomX(0.5)`, `getRandomY`, `getRandomZ(0.5)`).
    pub(super) fn shulker_bullet_trails(&mut self) {
        let bullets: Vec<Vec3> = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| matches!(p.kind, ProjectileKind::ShulkerBullet { .. }))
            .map(|p| p.position)
            .collect();
        let options = ParticleOptions::simple(ParticleType::EndRod);
        for at in bullets {
            for _ in 0..2 {
                let p = shulker_bullet_trail_at(at, self.particles.random());
                self.particles.add(&options, p, [0.0; 3]);
            }
        }
    }

    /// `handleAddEntity` for these types; false when `kind` isn't one.
    pub(super) fn spawn_remote_projectile(
        &mut self,
        kind: &str,
        packet: &horizon_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> bool {
        let id = packet.id;
        self.remove_remote_projectile(id as u32);
        self.spawn_remote_projectile_inner(kind, packet, rotation)
    }

    /// Whether the client tracks `id` already: asked by `AddEntity` before it tracks the new one.
    pub(super) fn tracks_remote_entity(&self, id: i32) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|r| r.tracked_entity(id).is_some())
    }

    /// `AddEntity`'s `spawn_remote_projectile`. Only an id the client already tracked (`replace`)
    /// can still be in `falling` or `tnts`, so a new id skips those passes; the crystals and the
    /// small lists are filtered every time, since the client adds to some of those itself.
    pub(super) fn spawn_added_projectile(
        &mut self,
        p: &horizon_protocol::packets::play::AddEntity,
        kind: &str,
        rotation: (f32, f32),
        replace: bool,
    ) {
        if replace {
            self.spawn_remote_projectile(kind, p, rotation);
        } else {
            self.crystals.retain(|c| c.id != p.id as u32);
            self.remove_remote_small_projectiles(p.id as u32);
            self.spawn_remote_projectile_inner(kind, p, rotation);
        }
    }

    /// `spawn_remote_projectile` without first removing an entity under the same id: for
    /// `AddEntity` of an id the client does not track yet, which no list holds.
    pub(super) fn spawn_remote_projectile_inner(
        &mut self,
        kind: &str,
        packet: &horizon_protocol::packets::play::AddEntity,
        rotation: (f32, f32),
    ) -> bool {
        let id = packet.id as u32;
        let position = packet.position;
        let velocity = packet.velocity;
        let data = packet.data;
        let at = Vec3::new(position[0], position[1], position[2]);
        let velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        let (yaw, pitch) = rotation;
        match kind {
            "minecraft:evoker_fangs" => self.insert_fangs(id, position, yaw, 0, 0),
            "minecraft:tnt" => self.tnts.push(super::tnt::PrimedTnt {
                ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                no_gravity: false,
                id,
                position: at,
                previous: at,
                velocity,
                fuse: 80,
                on_ground: false,
                support: Default::default(),
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                guest: None,
                primer: None,
                power: 4.0,
                used_portal: false,
                block_state: None,
                size_answer: None,
            }),
            // FallingBlockEntity.recreateFromPacket: the block state is the data.
            "minecraft:falling_block" => self.falling.push(FallingBlock {
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id,
                state: BlockStateId(data.max(0) as u32),
                start_pos: BlockPos::default(),
                position: at,
                previous: at,
                velocity,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: false,
                fall_distance: 0.0,
                on_ground: false,
                support: Default::default(),
                stuck: Vec3::ZERO,
                damage: Default::default(),
                saved: None,
                size_answer: None,
            }),
            "minecraft:trident" => {
                let mut t = super::trident::ThrownTrident::remote(id, at, yaw, pitch);
                t.velocity = velocity;
                // Projectile.getAddEntityPacket: the owner's id is the data.
                t.owner = data as u32;
                self.tridents.push(t);
            }
            "minecraft:firework_rocket" => {
                self.rockets
                    .push(super::fireworks::Rocket::remote(id, at, velocity));
            }
            "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:experience_bottle" => {
                self.potions.add_remote_thrown(id, kind, at, velocity);
            }
            "minecraft:area_effect_cloud" => self.potions.clouds.push(RemoteCloud {
                id,
                at: position,
                radius: 3.0,
                waiting: false,
                particle: default_cloud_particle(),
            }),
            "minecraft:eye_of_ender" => {
                self.end
                    .add_remote_eye(id, position, [velocity.x, velocity.y, velocity.z])
            }
            // FishingHook.recreateFromPacket: the owner's id is the data.
            "minecraft:fishing_bobber" => self.spawn_remote_hook(
                id,
                horizon_client::lan::playerdata::uuid_ints(packet.uuid),
                at,
                velocity,
                data,
            ),
            "minecraft:end_crystal" => {
                // EndCrystal's constructor starts `time` from the crystal's own
                // random, so each placed crystal spins from its own phase. The id is the
                // server's, given in the order its chunks load, so under `HORIZON_STILL` the
                // position alone seeds it.
                let drawn = horizon_client::mobs::entity_random(id, at)
                    .next_int_bound(100_000)
                    .unwrap_or(0);
                let time = super::dragon::Crystal::start_time(at, drawn, self.clock.still());
                self.crystals
                    .push(super::dragon::Crystal::new(id, at, true, time));
            }
            _ => {
                let Some(k) = projectile_kind(kind) else {
                    return false;
                };
                if k == ProjectileKind::LlamaSpit {
                    self.particles
                        .llama_spit_burst(position, [velocity.x, velocity.y, velocity.z]);
                }
                let mut p = Projectile::new(k, at, None);
                // SpectralArrow: its own type; its pickup item says so.
                if kind == "minecraft:spectral_arrow"
                    && let Some(a) = p.arrow.as_mut()
                {
                    a.pickup_item = ItemStack::new("minecraft:spectral_arrow", 1);
                }
                p.id = id;
                p.velocity = velocity;
                p.yaw = yaw;
                p.pitch = pitch;
                self.add_projectile(p);
            }
        }
        true
    }

    /// `handleSetEntityData` for these types: what changes how they look.
    pub(super) fn remote_projectile_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        let id = id as u32;
        self.remote_hook_data(id, values);
        if let Some(at) = self
            .potions
            .clouds
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.at)
        {
            // AreaEffectCloud.DATA_RADIUS, DATA_WAITING and DATA_PARTICLE.
            for (index, _, value) in values {
                let particle = match (index, value) {
                    (10, Value::Particle(p)) => self.received_particle(p, at),
                    _ => None,
                };
                let Some(c) = self.potions.clouds.iter_mut().find(|c| c.id == id) else {
                    return;
                };
                match (index, value) {
                    (8, Value::Float(r)) => c.radius = cloud_radius(*r),
                    (9, Value::Bool(w)) => c.waiting = *w,
                    (10, _) => c.particle = particle.unwrap_or_else(default_cloud_particle),
                    _ => {}
                }
            }
            return;
        }
        if self.rockets.iter().any(|r| r.id == id) {
            for (index, _, value) in values {
                match (index, value) {
                    // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE, as a trident's:
                    // the 0/1 fire state the next update replaces.
                    (0, Value::Byte(flags)) => {
                        if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id) {
                            r.fire_ticks = i32::from(flags & 1);
                        }
                    }
                    // FireworkRocketEntity.DATA_ID_FIREWORKS_ITEM: its
                    // explosions for `createFireworks`.
                    (8, Value::Item(stack)) => {
                        if let Some(stack) = self.to_stack(stack)
                            && let Some(r) = self.rockets.iter_mut().find(|r| r.id == id)
                        {
                            let (_, explosions) = fireworks_of(&stack);
                            r.explosions = explosions;
                            r.item = stack;
                        }
                    }
                    // DATA_ATTACHED_TO_TARGET (OptionalInt: the id plus 1,
                    // wrapping — a negative wire value is a high-bit id).
                    (9, Value::Id(v)) => {
                        let v = decode_optional_unsigned_int(*v).map(|id| id as u32);
                        if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id) {
                            r.attached_to = v;
                        }
                    }
                    // DATA_SHOT_AT_ANGLE.
                    (10, Value::Bool(a)) => {
                        if let Some(r) = self.rockets.iter_mut().find(|r| r.id == id) {
                            r.angled = *a;
                        }
                    }
                    _ => {}
                }
            }
        }
        // EyeOfEnder.DATA_ITEM_STACK: the stack an eye is drawn as.
        if let Some(stack) = values
            .iter()
            .find_map(|(index, _, value)| match (index, value) {
                (8, Value::Item(stack)) => Some(stack),
                _ => None,
            })
            && self.end.eye_positions().any(|(e, _)| e == id)
        {
            match self.to_stack(stack) {
                Some(stack) => {
                    self.end.remote_eye_item(id, stack);
                }
                // An empty stack replaces the old one; a stack refused for its
                // unnegotiated components leaves it.
                None if stack.is_none() => self.end.remote_eye_cleared(id),
                None => {}
            }
            return;
        }
        if self.potions.has_thrown(id) {
            // ThrowableItemProjectile.DATA_ITEM_STACK: the potion it is.
            for (index, _, value) in values {
                if let (8, Value::Item(stack)) = (index, value)
                    && let Some(stack) = self.to_stack(stack)
                {
                    self.potions.remote_thrown_item(id, stack);
                }
            }
            return;
        }
        // Fireball.DATA_ITEM_STACK: the item a fireball is drawn as.
        if let Some(stack) = values
            .iter()
            .find_map(|(index, _, value)| match (index, value) {
                (8, Value::Item(stack)) => Some(stack),
                _ => None,
            })
        {
            // An empty stack is an update too: it resets the item (`to_stack` drops it).
            let stack = self
                .to_stack(stack)
                .unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
            remote_projectile_item(&mut self.creatures.projectiles, id, stack);
        }
        for (index, _, value) in values {
            if let Some(t) = self.tnts.iter_mut().find(|t| t.id == id) {
                super::tnt_sync::apply_tnt_data(t, *index, value, self.pack.assets.registry);
            } else if let Some(i) = self.falling.iter().position(|f| f.id == id) {
                // FallingBlockEntity.DATA_START_POS (the model's seed).
                if let (8, Value::Pos(p)) = (index, value) {
                    self.falling
                        .update(i, |f| f.start_pos = BlockPos::new(p[0], p[1], p[2]));
                }
            } else if let Some(c) = self.crystals.iter_mut().find(|c| c.id == id) {
                // EndCrystal.DATA_BEAM_TARGET and DATA_SHOW_BOTTOM.
                match (index, value) {
                    (8, Value::OptPos(beam)) => c.beam = *beam,
                    (9, Value::Bool(show)) => c.show_bottom = *show,
                    _ => {}
                }
            } else if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id) {
                // AbstractArrow.ID_FLAGS (critical, no physics) and IN_GROUND, and
                // ThrownTrident.ID_LOYALTY.
                match (index, value) {
                    // Clients retain the server's fire flag until the next update.
                    (0, Value::Byte(flags)) => t.fire_ticks = i32::from(flags & 1),
                    (8, Value::Byte(flags)) => {
                        t.critical = flags & 1 != 0;
                        t.no_physics = flags & 2 != 0;
                    }
                    (10, Value::Bool(in_ground)) => t.in_ground = *in_ground,
                    (11, Value::Byte(loyalty)) => t.loyalty = u32::from(*loyalty as u8),
                    _ => {}
                }
            } else if let Some(i) = self.creatures.projectiles.iter().position(|p| p.id == id) {
                self.creatures.projectiles.update(i, |p| {
                    match (&mut p.kind, index, value) {
                        // Entity.DATA_SHARED_FLAGS_ID's FLAG_ONFIRE: Entity.isOnFire on
                        // a client, which draws the flames. A client doesn't count the
                        // fire down: the flag goes off when the server's fire is out.
                        (_, 0, Value::Byte(flags)) => {
                            if let Some(a) = p.arrow.as_mut() {
                                a.synced_fire = flags & 1 != 0;
                            } else {
                                p.synced_fire = flags & 1 != 0;
                            }
                        }
                        (_, 1, Value::Int(air_supply)) => p.air_supply = *air_supply,
                        // AbstractArrow.ID_FLAGS (critical) and IN_GROUND.
                        (ProjectileKind::Arrow { critical, .. }, 8, Value::Byte(flags)) => {
                            *critical = flags & 1 != 0;
                            if let Some(a) = p.arrow.as_mut() {
                                a.no_physics = flags & 2 != 0;
                            }
                        }
                        (ProjectileKind::Arrow { .. }, 5, Value::Bool(no_gravity)) => {
                            p.no_gravity = *no_gravity;
                        }
                        (ProjectileKind::Arrow { .. }, 10, Value::Bool(in_ground)) => {
                            // AbstractArrow.onSyncedDataUpdated: IN_GROUND turning true after
                            // the first tick starts the shake.
                            if *in_ground
                                && !p.stuck
                                && p.age > 0
                                && let Some(a) = p.arrow.as_mut()
                                && a.shake <= 0
                            {
                                a.shake = 7;
                            }
                            p.stuck = *in_ground;
                            if let Some(a) = p.arrow.as_mut() {
                                a.in_ground = *in_ground;
                            }
                        }
                        // Arrow.ID_EFFECT_COLOR.
                        (ProjectileKind::Arrow { .. }, 11, Value::Int(color)) => {
                            if let Some(a) = p.arrow.as_mut() {
                                a.effect_color = *color;
                            }
                        }
                        // WitherSkull.DATA_DANGEROUS.
                        (ProjectileKind::WitherSkull { dangerous }, 8, Value::Bool(d)) => {
                            *dangerous = *d;
                        }
                        _ => {}
                    }
                });
            }
        }
    }

    /// A move's rotation for a projectile or trident.
    pub(super) fn turn_remote_projectile(&mut self, id: i32, rotation: Option<(f32, f32)>) {
        let (id, Some((yaw, pitch))) = (id as u32, rotation) else {
            return;
        };
        if let Some(i) = self.creatures.projectiles.iter().position(|p| p.id == id) {
            self.creatures.projectiles.update(i, |p| {
                p.yaw = yaw;
                p.pitch = pitch;
            });
        } else if let Some(t) = self.tridents.iter_mut().find(|t| t.id == id) {
            t.yaw = yaw;
            t.pitch = pitch;
        }
    }

    /// `ThrownTrident.tick`'s return owner: `Entity.getEyePosition` of this
    /// game's player, or of a mob the server sent with its bounding-box
    /// width (the discard range for a non-player owner). Another player the
    /// server sent is a `Player` there, so no discard either; its width is
    /// the one its kind carries.
    fn remote_return_owner(&self, id: u32) -> Option<horizon_gameplay::trident::ReturnOwner> {
        if self.remote_player_id() == Some(id) {
            let eye = self.eye_position()?;
            return Some(horizon_gameplay::trident::ReturnOwner {
                eye: Vec3::new(eye[0], eye[1], eye[2]),
                width: None,
            });
        }
        let m = self.mobs.iter().find(|m| m.id == id)?;
        Some(horizon_gameplay::trident::ReturnOwner {
            eye: Vec3::new(m.position.x, m.position.y + m.eye_height(), m.position.z),
            // A player the server sent returns it by pickup, like this
            // game's own player; only a mob's owner discards it.
            width: (m.kind.id != "minecraft:player").then(|| m.dims().0),
        })
    }

    /// This client's own player's entity id on the server.
    fn remote_player_id(&self) -> Option<u32> {
        self.remote
            .as_ref()
            .map(|r| u32::from_ne_bytes(r.entity_id.to_ne_bytes()))
    }

    /// `FireworkRocketEntity.tick` for the rockets attached to this client's
    /// own player, once the player has moved (it ticks before them in
    /// `ClientLevel.tickEntities`), each with its spark.
    pub(super) fn tick_own_rockets(&mut self) {
        let Some(me) = self.remote_player_id() else {
            return;
        };
        if !self.clock.runs_normally()
            || self.player.is_none()
            || !self.rockets.iter().any(|r| r.attached_to == Some(me))
        {
            return;
        }
        let mut rockets = self.rockets.lift();
        #[cfg(test)]
        nested_spawn_tests::after_lift(self, nested_spawn_tests::Point::OwnRocket);
        for r in rockets.iter_mut().filter(|r| r.attached_to == Some(me)) {
            self.follow_own_player(r);
            self.rocket_spark(r);
        }
        self.rockets.restore(
            rockets,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
    }

    /// One tick of interpolation, as `tick_remote_objects`.
    pub(super) fn tick_remote_projectiles(&mut self, mut step: impl FnMut(u32, Vec3) -> Vec3) {
        self.tick_remote_fangs();
        // PrimedTnt.tick runs on a client too: it falls, bounces and burns its
        // fuse down (the swell and flash follow it) between the server's
        // updates (every 10 ticks), and a client discards it when the fuse
        // runs out; only the server explodes it.
        let (world, collision, assets, facts, fluids, border, blocks) = (
            &self.world,
            self.collision,
            &self.pack.assets,
            self.res.facts(),
            &self.res.motion().fluids,
            Some(self.border.geometry()),
            Some(world_movement!(self)),
        );
        self.tnts.retain_mut(|t| {
            // A fluid lookup that fails leaves it where its move put it.
            let _ = t.tick(
                world,
                collision,
                assets,
                facts,
                fluids,
                &self.loop_context,
                border,
                blocks,
            );
            t.fuse > 0
        });
        // PrimedTnt.tick: while the fuse is still lit, a client adds one SMOKE
        // particle at (x, y + 0.5, z). The server's Level.addParticle never
        // reaches this window.
        let smoking: Vec<Vec3> = self.tnts.iter().map(|t| t.position).collect();
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for p in smoking {
            self.particles.add(&smoke, [p.x, p.y + 0.5, p.z], [0.0; 3]);
        }
        // FallingBlockEntity.tick runs on a client too: the block falls by
        // itself between the server's updates (every 20 ticks), then waits
        // where it lands for the server to place it and remove it.
        let mut falling = self.falling.lift();
        #[cfg(test)]
        nested_spawn_tests::after_lift(self, nested_spawn_tests::Point::Falling);
        falling.for_each_mut(|f| {
            if let Ok(FallStep::Landed(_)) = self.fall_step(f, false, &[]) {
                // Block.updateEntityMovementAfterFallOn, then getAirDrag 0.98F.
                let drag = f64::from(0.98_f32);
                f.velocity = Vec3::new(f.velocity.x * drag, 0.0, f.velocity.z * drag);
            }
        });
        self.falling.restore(
            falling,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        // Projectiles tick on the client too and fly on between the tracker's
        // updates (10 to 20 ticks apart); a block stops them there, and only
        // the server decides what they hit.
        let mut projectiles = self.creatures.projectiles.lift();
        #[cfg(test)]
        nested_spawn_tests::after_lift(self, nested_spawn_tests::Point::Projectile);
        let bubbles: Vec<_> = projectiles
            .iter()
            .filter_map(Projectile::water_bubbles)
            .collect();
        let mut tridents = self.tridents.lift();
        #[cfg(test)]
        nested_spawn_tests::after_lift(self, nested_spawn_tests::Point::Trident);
        let mut arrow_events = Vec::new();
        let mut pearl_sparks = Vec::new();
        let rain = self.arrow_rain();
        let arrow_scene = self.arrow_scene(&rain);
        {
            let w = self.mob_world_base(&[]);
            let world = super::creatures::ProjWorld {
                w: &w,
                targets: &[],
                border: Some(self.border.bounds()),
            };
            projectiles.for_each_mut(|p| match p.kind {
                ProjectileKind::Arrow { .. } => {
                    let _ = horizon_client::arrows::tick_client(p, &arrow_scene);
                    if let Some(a) = p.arrow.as_mut() {
                        arrow_events.extend(
                            std::mem::take(&mut a.events)
                                .into_iter()
                                .map(|event| (p.position, event)),
                        );
                    }
                }
                ProjectileKind::ShulkerBullet { .. } => remote_bullet_tick(p, &world),
                _ => pearl_sparks.extend(remote_projectile_tick(p, &world)),
            });
            let mut discarded = Vec::new();
            for t in &mut tridents {
                // `ThrownTrident.tick` on the client discards a returning
                // trident at a mob owner's eye, as the server does.
                if t.remote_tick(&world, self.remote_return_owner(t.owner)) {
                    discarded.push(t.id);
                }
            }
            if !discarded.is_empty() {
                tridents.retain(|t| !discarded.contains(&t.id));
            }
        }
        drop(rain);
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        self.tridents.restore(
            tridents,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        for (at, event) in arrow_events {
            self.arrow_event(at, event);
        }
        let portal = ParticleOptions::simple(ParticleType::Portal);
        for (at, speed) in pearl_sparks {
            self.particles.add(&portal, at, speed);
        }
        self.arrow_effect_particles();
        let trails: Vec<Vec3> = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| has_smoke_trail(&p.kind))
            .map(|p| p.position)
            .collect();
        self.smoke_trails(trails);
        self.dragon_breath_trails();
        self.shulker_bullet_trails();
        self.throwable_bubbles(bubbles);
        // FireworkRocketEntity.tick: a rocket attached to another entity
        // follows it, and every rocket leaves its spark trail on a client. One
        // boosting this client's own player ticks after it (`tick_own_rockets`).
        let me = self.remote_player_id();
        let mut rockets = self.rockets.lift();
        #[cfg(test)]
        nested_spawn_tests::after_lift(self, nested_spawn_tests::Point::RemoteRocket);
        for r in &mut rockets {
            r.remote_step(
                &mut SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: None,
                },
                &self.loop_context,
            );
            if let Some(target) = r.attached_to {
                if me == Some(target) {
                    continue;
                }
                if let Some(m) = self.mobs.iter().find(|m| m.id == target) {
                    Self::follow_holder(r, m);
                }
            }
            self.rocket_spark(r);
        }
        self.rockets.restore(
            rockets,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        for c in &mut self.crystals {
            c.time += 1;
            c.position = step(c.id, c.position);
        }
        self.step_remote_thrown();
        self.tick_remote_hooks();
        self.end.step_remote_eyes();
        self.tick_remote_clouds();
    }

    /// `AreaEffectCloud.clientTick` for each cloud a server tracks.
    fn tick_remote_clouds(&mut self) {
        for c in &self.potions.clouds {
            cloud_client_tick(&mut self.particles, c.at, c.radius, c.waiting, &c.particle);
        }
    }

    pub(super) fn remove_remote_projectile(&mut self, id: u32) {
        // One id, reached through the index instead of a full-list retain
        // (the batched `RemoveEntities` path in `remove_entities` still
        // filters both lists once per packet). The removal shifts the tail
        // of its list; the index's next lookup validates and rebuilds.
        if let Some(i) = self.tnt_index.find(&self.tnts, |t| t.id, id) {
            self.tnts.remove(i);
        }
        if let Some(i) = self.falling_index.find(&self.falling, |f| f.id, id) {
            self.falling.remove(i);
        }
        self.crystals.retain(|c| c.id != id);
        self.remove_remote_small_projectiles(id);
    }

    pub(super) fn remove_remote_small_projectiles(&mut self, id: u32) {
        self.fangs.list.retain(|f| f.id != id);
        self.creatures.projectiles.retain(|p| p.id != id);
        self.tridents.retain(|t| t.id != id);
        self.rockets.retain(|r| r.id != id);
        self.potions.remove_remote_thrown(id);
        self.potions.clouds.retain(|c| c.id != id);
        self.end.remove_remote_eye(id);
        self.remove_remote_hook(id);
    }

    /// Every one a server sent (a new connection, level or dimension).
    pub(super) fn clear_remote_projectiles(&mut self) {
        self.fangs.list.clear();
        self.tnts.clear();
        self.tnt_index.clear();
        self.falling.clear();
        self.falling_index.clear();
        self.dropped_index.clear();
        self.orb_index.clear();
        // The cached falling models name this world's pack and atlas; the
        // pack swap clears them too, and a fresh world starts them empty.
        self.falling_vertices.get_mut().clear();
        self.creatures.projectiles.clear();
        self.tridents.clear();
        self.rockets.clear();
        self.crystals.clear();
        // The dragon a server sent goes with its crystals.
        self.dragon.discard();
        self.potions.clear_thrown();
        self.potions.clouds.clear();
        self.end.clear_remote_eyes();
        self.clear_remote_hooks();
    }

    /// Their kind and place, for `status`.
    pub(super) fn projectiles_status(&self) -> Vec<serde_json::Value> {
        use serde_json::json;
        let at = |p: Vec3| [p.x, p.y, p.z];
        let mut out = Vec::new();
        for f in &self.fangs.list {
            out.push(
                json!({"id": f.id, "kind": "minecraft:evoker_fangs", "position": f.pos,
                "yaw": f.yaw, "started": f.started, "life": f.life}),
            );
        }
        for t in &self.tnts {
            out.push(json!({"id": t.id, "kind": "minecraft:tnt", "position": at(t.position), "fuse": t.fuse}));
        }
        for f in &self.falling {
            out.push(json!({"id": f.id, "kind": "minecraft:falling_block", "position": at(f.position), "velocity": at(f.velocity), "state": f.state.0}));
        }
        for b in &self.boats {
            out.push(json!({"id": b.id, "kind": "minecraft:boat", "position": at(b.position), "velocity": at(b.velocity)}));
        }
        for c in &self.carts {
            out.push(json!({"id": c.id, "kind": "minecraft:minecart", "position": at(c.position), "velocity": at(c.velocity)}));
        }
        for c in &self.crystals {
            out.push(json!({"id": c.id, "kind": "minecraft:end_crystal", "position": at(c.position), "show_bottom": c.show_bottom}));
        }
        for t in &self.tridents {
            out.push(json!({"id": t.id, "kind": "minecraft:trident", "position": at(t.position), "velocity": at(t.velocity), "on_fire": t.fire_ticks > 0}));
        }
        for r in &self.rockets {
            out.push(json!({"id": r.id, "kind": "minecraft:firework_rocket", "position": at(r.position), "velocity": at(r.velocity)}));
        }
        for p in &self.creatures.projectiles {
            out.push(json!({"id": p.id, "kind": format!("{:?}", p.kind).split([' ', '{']).next().unwrap_or(""), "position": at(p.position), "velocity": at(p.velocity),
                "player_owned": p.owner == Some(horizon_client::mobs::Who::Player),
                "on_fire": p.arrow.as_ref().is_some_and(|a| a.on_fire())}));
        }
        for (kind, p, _) in self.potions.thrown_entities() {
            out.push(json!({"kind": kind, "position": at(p)}));
        }
        for (id, p) in self.end.eye_positions() {
            out.push(json!({"id": id, "kind": "minecraft:eye_of_ender", "position": p}));
        }
        out.extend(self.hooks_status());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::mobs::Who;
    use horizon_core::geometry::Aabb;

    /// `AreaEffectCloud.setRadius` keeps a radius between 0 and 32, so a
    /// tick draws at most ceil(1024 * PI) = 3217 particles, whatever radius
    /// a server sends.
    #[test]
    fn a_cloud_counts_its_particles_from_a_radius_of_at_most_32() {
        // ceil(9 * PI) = ceil(28.27) = 29.
        assert_eq!(cloud_particle_count(3.0), 29);
        assert_eq!(cloud_particle_count(1.0e6), 3217);
        assert_eq!(cloud_particle_count(f32::INFINITY), 3217);
        assert_eq!(cloud_particle_count(f32::NAN), 0);
        assert_eq!(cloud_particle_count(-3.0), 0);
        assert_eq!(cloud_radius(f32::NAN), 0.0);
        assert_eq!(cloud_radius(1.0e6), 32.0);
    }

    /// A world with nothing in it: the client tick of a projectile only
    /// needs the blocks around it.
    struct Empty;
    impl ProjectileWorld for Empty {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    /// An upward bubble column at (0, 100, 0) with water over it.
    struct Column;
    impl ProjectileWorld for Column {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
        fn bubble_column(&self, p: [i32; 3]) -> Option<(bool, bool)> {
            (p == [0, 100, 0]).then_some((false, false))
        }
    }

    /// `ShulkerBullet.tick` applies the blocks' effects on the client too
    /// (`applyEffectsFromBlocks` after its move), so a bullet in a bubble
    /// column gets `Projectile.onInsideBubbleColumn`'s 0.06 up and its fall
    /// reset there, between the server's updates.
    #[test]
    fn a_client_shulker_bullet_in_a_bubble_column_is_pushed_up() {
        let mut p = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Player),
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            Vec3::new(0.5, 100.1, 0.5),
            None,
        );
        p.fall_distance = 5.0;
        remote_bullet_tick(&mut p, &Column);
        assert_eq!(p.velocity, Vec3::new(0.0, 0.06, 0.0));
        assert_eq!(p.fall_distance, 0.0);
        assert!(p.bubble_surfaces.is_empty());
    }

    /// A thrown item, as a server's client tracks it: the spawn position and
    /// the motion the server gave it.
    fn thrown(kind: ProjectileKind) -> Projectile {
        let mut p = Projectile::new(kind, Vec3::new(0.0, 100.0, 0.0), None);
        p.velocity = Vec3::new(1.5, 0.0, 0.0);
        p
    }

    /// The same, under the id a server tracks it by.
    fn tracked(kind: ProjectileKind, id: u32) -> Projectile {
        let mut p = thrown(kind);
        p.id = id;
        p
    }

    #[test]
    fn a_shulker_bullet_trail_stays_inside_its_box() {
        let at = Vec3::new(10.0, 20.0, 30.0);
        let mut random = horizon_core::random::LegacyRandom::new(1);
        for _ in 0..32 {
            let [x, y, z] = shulker_bullet_trail_at(at, &mut random);
            assert!((x - at.x).abs() <= 0.3125 * 0.5 + 1e-12, "{x}");
            assert!((0.0..0.3125 + 1e-12).contains(&(y - at.y)), "{y}");
            assert!((z - at.z).abs() <= 0.3125 * 0.5 + 1e-12, "{z}");
        }
    }

    /// `Entity.setOldPosAndRot`: what the renderer interpolates a projectile's
    /// rotation from is the rotation the last tick ended with. An arrow shot
    /// straight up at the lowest power a bow fires turns over within a few
    /// ticks, so every tick has to carry the value of the one before it.
    #[test]
    fn a_thrown_item_flies_on_between_the_server_updates() {
        // A thrown egg, an ender pearl and a wind charge (arismoko/horizon#1762): the server
        // sends their position every 10 ticks, and the client ticks them
        // itself in between, as vanilla's no-op interpolation handler does.
        for kind in [
            ProjectileKind::Egg,
            ProjectileKind::EnderPearl,
            ProjectileKind::WindCharge,
        ] {
            let mut p = thrown(kind);
            remote_projectile_tick(&mut p, &Empty);
            assert!(p.position.x > 1.0, "the projectile did not fly on: {p:?}");
            // A second tick moves it further: it keeps flying, not a hop.
            let first = p.position.x;
            remote_projectile_tick(&mut p, &Empty);
            assert!(p.position.x > first, "the projectile stopped: {p:?}");
        }
    }

    /// A floor whose top is at y = 100, under the whole world.
    struct Floor;
    impl ProjectileWorld for Floor {
        fn clip(&self, from: Vec3, to: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            (from.y >= 100.0 && to.y < 100.0)
                .then(|| (Vec3::new(to.x, 100.0, to.z), [0, 99, 0], [0, 1, 0]))
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &[]
        }
    }

    /// `ThrownEnderpearl.onHit` runs on a client too: a server's pearl that
    /// lands there bursts into its 32 PORTAL sparks, which no packet carries.
    /// A pearl in flight and another thrown item that lands draw none.
    #[test]
    fn a_remote_ender_pearl_bursts_where_it_lands() {
        let mut pearl = thrown(ProjectileKind::EnderPearl);
        pearl.velocity = Vec3::new(0.0, -1.0, 0.0);
        pearl.position = Vec3::new(0.0, 100.5, 0.0);
        assert!(remote_projectile_tick(&mut pearl.clone(), &Empty).is_empty());
        let sparks = remote_projectile_tick(&mut pearl, &Floor);
        assert_eq!(sparks.len(), 32);
        assert!(
            sparks
                .iter()
                .all(|(at, speed)| (100.0..102.0).contains(&at[1]) && speed[1] == 0.0),
            "{sparks:?}"
        );
        let mut egg = thrown(ProjectileKind::Egg);
        egg.velocity = Vec3::new(0.0, -1.0, 0.0);
        egg.position = Vec3::new(0.0, 100.5, 0.0);
        assert!(remote_projectile_tick(&mut egg, &Floor).is_empty());
    }

    #[test]
    fn a_thrown_item_falls_and_drags_like_a_throwable_projectile() {
        // ThrowableProjectile.tick: gravity 0.03, then the air drag 0.99F
        // (`getAirDrag`, a float widened to the double it scales by).
        let drag = f64::from(0.99_f32);
        let mut p = thrown(ProjectileKind::Egg);
        remote_projectile_tick(&mut p, &Empty);
        assert!((p.velocity.x - 1.5 * drag).abs() < 1e-9, "{p:?}");
        assert!((p.velocity.y - (-0.03 * drag)).abs() < 1e-9, "{p:?}");
        // A wind charge keeps its speed: no gravity and no drag
        // (AbstractWindCharge: acceleration 0, inertia 1).
        let mut p = thrown(ProjectileKind::WindCharge);
        remote_projectile_tick(&mut p, &Empty);
        assert!((p.velocity.x - 1.5).abs() < 1e-9, "{p:?}");
        assert!((p.velocity.y - 0.0).abs() < 1e-9, "{p:?}");
    }

    #[test]
    fn a_power_packet_gives_a_fireball_the_power_its_next_tick_uses() {
        // ClientPacketListener.handleProjectilePowerPacket: the fireball with
        // id 12 gets the power the server sends bundled with its motion.
        let mut list: horizon_client::join_seq::JoinList<Projectile, false> =
            [tracked(ProjectileKind::LargeFireball { power: 1 }, 12)]
                .into_iter()
                .collect();
        remote_projectile_power(&mut list, 12, 0.5);
        assert_eq!(list[0].acceleration, 0.5);
        // AbstractHurtingProjectile.applyInertia: (1.5 + 0.5) * (double) 0.95f.
        list.update(0, |p| {
            remote_projectile_tick(p, &Empty);
        });
        assert_eq!(list[0].velocity.x, 1.899_999_976_158_142);
    }

    #[test]
    fn a_power_packet_ignores_an_arrow_an_unknown_id_and_a_thrown_item() {
        // Vanilla's instanceof AbstractHurtingProjectile: an arrow and a
        // thrown egg are none, and no entity is id 99.
        let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
            tracked(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                3,
            ),
            tracked(ProjectileKind::Egg, 4),
            tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
        ]
        .into_iter()
        .collect();
        remote_projectile_power(&mut list, 3, 0.5);
        remote_projectile_power(&mut list, 4, 0.5);
        remote_projectile_power(&mut list, 99, 0.5);
        assert_eq!(
            list.iter().map(|p| p.acceleration).collect::<Vec<_>>(),
            [0.1; 3]
        );
    }

    #[test]
    fn a_guest_draws_a_fireball_as_the_item_the_server_sends() {
        // `ClientPacketListener.handleSetEntityData` of
        // Fireball.DATA_ITEM_STACK: the item `Fireball.getItem` returns, which
        // is the fire charge the default was until the server says otherwise.
        let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
            tracked(ProjectileKind::LargeFireball { power: 1 }, 12),
            tracked(ProjectileKind::SmallFireball, 13),
        ]
        .into_iter()
        .collect();
        remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:diamond", 4));
        assert_eq!(
            list[0].item.as_ref().map(|i| (&*i.item, i.count)),
            Some(("minecraft:diamond", 1)),
            "one of it, as `setItem` keeps"
        );
        // The default fire charge goes back when the server sends an empty
        // stack.
        remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:air", 1));
        assert_eq!(
            list[1].item.as_ref().map(|i| (&*i.item, i.count)),
            Some(("minecraft:fire_charge", 1))
        );
    }

    #[test]
    fn a_guests_egg_breaks_into_crumbs_of_the_item_the_server_sends() {
        // ThrowableItemProjectile.DATA_ITEM_STACK: `ThrownEgg` and `Snowball`
        // break into `ItemParticleOption(ITEM, getItem())`, the synced stack,
        // their kind's own item until the server sends another.
        let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
            tracked(ProjectileKind::Egg, 12),
            tracked(ProjectileKind::Snowball, 13),
            tracked(ProjectileKind::Egg, 14),
        ]
        .into_iter()
        .collect();
        remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:blue_egg", 3));
        remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:diamond", 1));
        let crumbs = |p: &Projectile| p.thrown_stack().map(|s| (s.item.to_string(), s.count));
        assert_eq!(crumbs(&list[0]), Some(("minecraft:blue_egg".into(), 1)));
        assert_eq!(crumbs(&list[1]), Some(("minecraft:diamond".into(), 1)));
        assert_eq!(crumbs(&list[2]), Some(("minecraft:egg".into(), 1)));
    }

    #[test]
    fn a_guests_pearl_is_drawn_as_the_item_the_server_sends() {
        // ThrowableItemProjectile.DATA_ITEM_STACK of an ender pearl, an
        // experience bottle and a mod's thrown type: the stack the guest
        // draws (`ThrownItemRenderer`'s `getItem`), its kind's default
        // until the server sends another — an empty stack puts a pearl
        // back to its own sprite.
        use horizon_client::projectiles::ThrownType;
        static BOLT: ThrownType = ThrownType {
            id: "ruby:bolt",
            item: "ruby:gem",
            damage: 2.0,
            slot: 0,
        };
        let mut list: horizon_client::join_seq::JoinList<Projectile, false> = [
            tracked(ProjectileKind::EnderPearl, 12),
            tracked(ProjectileKind::ExperienceBottle, 13),
            tracked(ProjectileKind::Thrown(&BOLT), 14),
            tracked(ProjectileKind::EnderPearl, 15),
        ]
        .into_iter()
        .collect();
        remote_projectile_item(&mut list, 12, ItemStack::new("minecraft:diamond", 4));
        remote_projectile_item(&mut list, 13, ItemStack::new("minecraft:emerald", 1));
        remote_projectile_item(&mut list, 14, ItemStack::new("minecraft:diamond", 1));
        remote_projectile_item(&mut list, 15, ItemStack::new("minecraft:diamond", 1));
        remote_projectile_item(&mut list, 15, ItemStack::new("minecraft:air", 0));
        let drawn = |p: &Projectile| p.drawn_item().map(|s| (s.item.to_string(), s.count));
        assert_eq!(drawn(&list[0]), Some(("minecraft:diamond".into(), 1)));
        assert_eq!(drawn(&list[1]), Some(("minecraft:emerald".into(), 1)));
        assert_eq!(drawn(&list[2]), Some(("minecraft:diamond".into(), 1)));
        assert_eq!(drawn(&list[3]), None);
        assert_eq!(list[3].item_sprite(), Some("item/ender_pearl"));
        assert_eq!(
            list[3]
                .thrown_stack()
                .map(|s| (s.item.to_string(), s.count)),
            Some(("minecraft:ender_pearl".into(), 1))
        );
    }
}

#[cfg(test)]
mod nested_spawn_tests {
    use super::*;
    use std::cell::Cell;
    const ID: u32 = 1_900_000_001;
    const AT: Vec3 = Vec3::new(3.5, 80.0, 3.5);
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Point {
        Falling,
        Projectile,
        Trident,
        RemoteRocket,
        OwnRocket,
    }
    type Spawn = fn(&mut Game<'_>, u32);
    thread_local! { static PENDING: Cell<Option<(Point, Spawn)>> = const { Cell::new(None) }; }
    pub(super) fn after_lift(game: &mut Game<'_>, point: Point) {
        if let Some((expected, spawn)) = PENDING.get()
            && point == expected
        {
            PENDING.set(None);
            spawn(game, ID);
        }
    }
    fn with_spawn(point: Point, spawn: Spawn, action: impl FnOnce()) {
        assert!(PENDING.replace(Some((point, spawn))).is_none());
        action();
        assert!(PENDING.take().is_none(), "requested lift was not exercised");
    }
    fn spawn(game: &mut Game<'_>, kind: &str, data: i32, id: u32) {
        assert!(game.spawn_remote_projectile(
            kind,
            &horizon_protocol::packets::play::AddEntity {
                id: id as i32,
                uuid: u128::from(id),
                kind: 0,
                position: [AT.x, AT.y, AT.z],
                velocity: [1.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data
            },
            (0.0, 0.0),
        ));
    }
    fn falling(game: &mut Game<'_>, id: u32) {
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        spawn(game, "minecraft:falling_block", sand.0 as i32, id);
    }
    fn projectile(game: &mut Game<'_>, id: u32) {
        spawn(game, "minecraft:shulker_bullet", 0, id);
    }
    fn trident(game: &mut Game<'_>, id: u32) {
        spawn(game, "minecraft:trident", 0, id);
    }
    fn rocket(game: &mut Game<'_>, id: u32) {
        spawn(game, "minecraft:firework_rocket", 0, id);
    }
    fn own_rocket(game: &mut Game<'_>, id: u32) {
        rocket(game, id);
        let me = game.remote.as_ref().unwrap().entity_id as u32;
        game.rockets.for_each_mut(|r| {
            if r.id == id {
                r.attached_to = Some(me);
            }
        });
    }
    fn identities(
        game: &mut Game<'_>,
        point: Point,
        remove: bool,
    ) -> Vec<(u32, horizon_client::join_seq::JoinSeq)> {
        macro_rules! rows {
            ($list:expr) => {{
                if remove {
                    let _ = $list.remove(1);
                }
                $list.iter().map(|e| (e.id, e.join)).collect()
            }};
        }
        match point {
            Point::Falling => rows!(game.falling),
            Point::Projectile => rows!(game.creatures.projectiles),
            Point::Trident => rows!(game.tridents),
            Point::RemoteRocket | Point::OwnRocket => rows!(game.rockets),
        }
    }
    struct Case {
        point: Point,
        spawn: Spawn,
        position: fn(&Game<'_>) -> Vec3,
    }
    #[test]
    #[ignore = "daily"]
    fn remote_lift_restores_each_nested_spawn_without_ticking_it_early() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            for case in [
                Case {
                    point: Point::Falling,
                    spawn: falling,
                    position: |g| g.falling.iter().find(|e| e.id == ID).unwrap().position,
                },
                Case {
                    point: Point::Projectile,
                    spawn: projectile,
                    position: |g| {
                        g.creatures
                            .projectiles
                            .iter()
                            .find(|e| e.id == ID)
                            .unwrap()
                            .position
                    },
                },
                Case {
                    point: Point::Trident,
                    spawn: trident,
                    position: |g| g.tridents.iter().find(|e| e.id == ID).unwrap().position,
                },
                Case {
                    point: Point::RemoteRocket,
                    spawn: rocket,
                    position: |g| g.rockets.iter().find(|e| e.id == ID).unwrap().position,
                },
            ] {
                game.clear_remote_projectiles();
                for id in [71, 72, 73] {
                    (case.spawn)(game, id);
                }
                let mut expected = identities(game, case.point, true);
                with_spawn(case.point, case.spawn, || {
                    game.tick_remote_projectiles(|_, at| at)
                });
                assert_eq!(
                    (case.position)(game),
                    AT,
                    "{:?} ticked during its spawn pass",
                    case.point
                );
                let actual = identities(game, case.point, false);
                expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
                assert_eq!(
                    actual, expected,
                    "{:?} whole-list identity/order",
                    case.point
                );
                game.tick_remote_projectiles(|_, at| at);
                assert!(
                    (case.position)(game).x > AT.x,
                    "{:?} missed the next pass",
                    case.point
                );
            }
        });
    }
    #[test]
    #[ignore = "daily"]
    fn own_rocket_lift_keeps_a_new_attachment_until_the_next_pass() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "NestedRocket").unwrap();
            game.remote.as_mut().unwrap().entity_id = 99;
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(20.0, 80.0, 20.0))
                    .unwrap(),
            );
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            for id in [7, 8, 9] {
                own_rocket(game, id);
            }
            let mut expected = identities(game, Point::OwnRocket, true);
            with_spawn(Point::OwnRocket, own_rocket, || game.tick_own_rockets());
            assert_eq!(
                game.rockets.iter().find(|r| r.id == ID).unwrap().position,
                AT
            );
            let actual = identities(game, Point::OwnRocket, false);
            expected.push(*actual.iter().find(|e| e.0 == ID).unwrap());
            assert_eq!(actual, expected);
            game.tick_own_rockets();
            assert_ne!(
                game.rockets.iter().find(|r| r.id == ID).unwrap().position,
                AT
            );
        });
    }
}
