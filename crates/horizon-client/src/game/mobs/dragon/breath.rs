// Ender dragon breath clouds and fireballs (`DragonFireball`, `AreaEffectCloud`).

/// `HealOrHarmMobEffect.applyInstantaneousEffect` at an `AreaEffectCloud`'s
/// 0.5 scale: `(int) (scale * (6 << amplifier) + 0.5)`.
fn harm_amount(amplifier: u32) -> f32 {
    (0.5 * f64::from(6u32 << amplifier) + 0.5) as i32 as f32
}

/// Whether a cloud at `at` (its floor) reaches a living entity: its box is
/// `radius * 2` wide and 0.5 tall, and the entity's position must lie within
/// the radius horizontally.
fn cloud_hits(at: [f64; 3], radius: f32, bounds: Aabb, pos: Vec3) -> bool {
    let r = f64::from(radius);
    let area = Aabb::new(
        Vec3::new(at[0] - r, at[1], at[2] - r),
        Vec3::new(at[0] + r, at[1] + 0.5, at[2] + r),
    );
    let (dx, dz) = (pos.x - at[0], pos.z - at[2]);
    bounds.intersects(area) && dx * dx + dz * dz <= f64::from(radius * radius)
}

/// `AreaEffectCloud.WAIT_TIME` default: the cloud is inert for its first 20
/// ticks (no radius growth, no effects).
const BREATH_WAIT: i32 = 20;

/// `AreaEffectCloud.serverTick`: discarded once `tickCount - waitTime >=
/// duration`, so the wait does not count against the duration.
pub(super) fn breath_expired(age: i32, duration: i32) -> bool {
    age - BREATH_WAIT >= duration
}

/// `AreaEffectCloud.serverTick` victims: every 5 ticks after the wait, drop
/// entries whose delay (`reapplicationDelay` 20) has passed, then return the
/// candidates not in the map, recording them until `age + 20`.
fn breath_victims<T: Copy + PartialEq>(
    age: i32,
    victims: &mut Vec<(T, i32)>,
    candidates: impl IntoIterator<Item = T>,
) -> Vec<T> {
    if age < BREATH_WAIT || age % 5 != 0 {
        return Vec::new();
    }
    victims.retain(|&(_, until)| age < until);
    let mut hit = Vec::new();
    for who in candidates {
        if !victims.iter().any(|&(v, _)| v == who) {
            victims.push((who, age + 20));
            hit.push(who);
        }
    }
    hit
}

/// `DragonStrafePlayerPhase.doServerTick`: narrow the normalized dot before
/// acos, and the degree result before applying the half-degree bias.
fn within_strafe_angle(yaw: f32, dx: f64, dz: f64) -> bool {
    let r = f64::from(yaw * trig::DEG_TO_RAD);
    let dir = Vec3::new(f64::from(trig::sin(r)), 0.0, f64::from(-trig::cos(r))).normalize();
    let aim = Vec3::new(dx, 0.0, dz).normalize();
    let dot = dir.dot(aim) as f32;
    let angle = horizon_world::view_direction::acos(f64::from(dot)) * f64::from(trig::RAD_TO_DEG);
    (0.0..10.0).contains(&(angle as f32 + 0.5))
}

/// `DragonFireball.onHit`: the cloud moves to the first living entity in the
/// fireball's box inflated by (4, 2, 4) that is within 4 blocks of it.
/// `feet` is the fireball's position (the bottom of its 1x1x1 box).
fn fireball_cloud_origin(feet: [f64; 3], targets: &[(Aabb, Vec3)]) -> [f64; 3] {
    let area = Aabb::new(
        Vec3::new(feet[0] - 4.5, feet[1] - 2.0, feet[2] - 4.5),
        Vec3::new(feet[0] + 4.5, feet[1] + 3.0, feet[2] + 4.5),
    );
    for (bounds, pos) in targets {
        let (dx, dy, dz) = (pos.x - feet[0], pos.y - feet[1], pos.z - feet[2]);
        if bounds.intersects(area) && dx * dx + dy * dy + dz * dz < 16.0 {
            return [pos.x, pos.y, pos.z];
        }
    }
    feet
}

impl Game<'_> {
    /// `DragonStrafePlayerPhase`'s shot: `new DragonFireball(level, dragon,
    /// direction.normalize())`, whose `AbstractHurtingProjectile` constructor
    /// takes the dragon as its owner and `assignDirectionalMovement`s the
    /// direction normalized again times `accelerationPower` (0.1), then
    /// `snapTo` the start with the angles (0, 0), which undoes the
    /// constructor's `setRot(dragon)`: unlike a blaze's, ghast's or wither's,
    /// it does not start at its shooter's rotation. It joins the level's other
    /// projectiles.
    fn spawn_dragon_fireball(&mut self, at: Vec3, dir: Vec3) {
        // Vec3.normalize: a vector shorter than 1e-5 is zero.
        let normalize = |v: Vec3| {
            let l = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
            if l < 1.0e-5 {
                Vec3::new(0.0, 0.0, 0.0)
            } else {
                Vec3::new(v.x / l, v.y / l, v.z / l)
            }
        };
        let n = normalize(normalize(dir));
        self.audio.play(
            "minecraft:entity.ender_dragon.shoot",
            Some([at.x, at.y, at.z]),
            10.0,
            1.0,
        );
        let owner = self.dragon.as_ref().map(|d| Who::Mob(d.id));
        let mut p = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::DragonFireball,
            at,
            owner,
        );
        p.acceleration = 0.1;
        p.velocity = Vec3::new(n.x * 0.1, n.y * 0.1, n.z * 0.1);
        self.add_projectile(p);
    }
    /// `DragonFireball.onHit` where it burst (`next`): the dragon's breath
    /// cloud and level event 2006, as the fireballs of the dragon's own list
    /// burst before they joined the other projectiles.
    pub(super) fn dragon_fireball_on_hit(&mut self, next: Vec3) {
        let snap_targets: Vec<(Aabb, Vec3)> = self
            .fight_players()
            .iter()
            .filter(|p| p.alive)
            .map(|p| (p.bounds, p.position))
            .chain(
                self.mobs
                    .iter()
                    .filter(|m| m.alive())
                    .map(|m| (m.bounds(), m.position)),
            )
            .collect();
        let id = self.take_entity_id();
        // `next` is the projectile box's bottom (its position), already the
        // hit location vanilla uses; the old -0.5 was for a box-center position.
        let feet = next.components();
        let at = fireball_cloud_origin(feet, &snap_targets);
        self.breath_clouds.push(Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            at,
            motion: [0.0; 3],
            radius: 3.0,
            age: 0,
            duration: 600,
            from_dragon: false,
            victims: Vec::new(),
            potion: None,
        });
        self.level_event_at(2006, feet.map(jmath::floor_i32), 1);
    }
    pub(super) fn end_dragon_flame(&mut self) {
        let mut ended = false;
        let mut burning = Vec::new();
        for d in self.dragon.iter_mut() {
            if std::mem::take(&mut d.flame_ended) {
                d.flame = None;
                ended = true;
            }
            burning.extend(d.flame);
        }
        if ended {
            // Another dragon's flame burns on.
            self.retain_breath_clouds(|c| !c.from_dragon || burning.contains(&c.id));
        }
    }
    /// `AreaEffectCloud.tick` for dragon breath. Lingering potions tick separately.
    pub(super) fn tick_breath(&mut self) {
        self.end_dragon_flame();
        // `ServerLevel.tick`: a cloud created during the entity pass (by
        // a fireball impact or a flaming dragon) first ticks next pass.
        let born = self.ordered.born;
        let due = |c: &Breath| c.potion.is_none() && c.join < born;
        if !self.breath_clouds.iter().any(due) {
            return;
        }
        // What instant damage reaches: neither creative nor spectator players.
        let players: Vec<FightPlayer> = self
            .fight_players()
            .into_iter()
            .filter(|p| p.alive && !p.creative && !p.spectator)
            .collect();
        // `AreaEffectCloud.serverTick`: the mobs instant damage can affect too.
        let mobs: Vec<(u32, Aabb, Vec3)> = {
            let tags = &self.stations().enchantments.entity_tags;
            self.mobs
                .iter()
                .filter(|m| m.alive() && mob_can_be_affected(tags, &m.kind.id, "instant_damage"))
                .map(|m| (m.id, m.bounds(), m.position))
                .collect()
        };
        let mut harmed: Vec<(FightWho, f32, [f64; 3], u32)> = Vec::new();
        let mut harmed_mobs: Vec<(u32, i32, [f64; 3], u32)> = Vec::new();
        let ticking = self.entity_ticking_area();
        let mut clouds = self.breath_clouds.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        clouds.retain_mut(|c| {
            if !due(c) || !ticking(c.at[0].floor() as i32, c.at[2].floor() as i32) {
                return true;
            }
            // `Entity.baseTick`: fire-immune even when `/data` set Fire, and the
            // loaded `PortalCooldown` counts down.
            if let Some(raw) = self.persist.raw.get_mut(&c.id) {
                horizon_client::entity_nbt::count_down_portal_cooldown(raw);
                horizon_client::entity_nbt::clear_positive_fire(raw);
            }
            c.age += 1;
            if breath_expired(c.age, c.duration) {
                return self.forget_expired_cloud(c.id);
            }
            if !c.from_dragon && c.age >= BREATH_WAIT {
                // DragonFireball's cloud: radius per tick (7 - 3) / duration.
                c.radius += (7.0 - 3.0) / c.duration as f32;
            }
            let r = c.radius;
            for _ in 0..((std::f32::consts::PI * r * r) as i32).min(40) {
                let a = self.world.random.next_float() * std::f32::consts::TAU;
                let d = self.world.random.next_float().sqrt() * r;
                let at = [
                    c.at[0] + f64::from(a.cos() * d),
                    c.at[1],
                    c.at[2] + f64::from(a.sin() * d),
                ];
                self.particles.add_with(
                    &ParticleOptions::simple(ParticleType::DragonBreath),
                    at,
                    [0.0, 0.0, 0.0],
                    false,
                    true,
                );
            }
            // AreaEffectCloud: after its wait, each entity every 20 ticks.
            // Instant damage I from the flame cloud, II from a fireball's,
            // both at the cloud's 0.5 scale.
            let amount = harm_amount(u32::from(!c.from_dragon));
            let inside = players
                .iter()
                .filter(|p| cloud_hits(c.at, r, p.bounds, p.position))
                .map(|p| Victim::Player(p.who))
                .chain(
                    mobs.iter()
                        .filter(|m| cloud_hits(c.at, r, m.1, m.2))
                        .map(|m| Victim::Mob(m.0)),
                );
            for victim in breath_victims(c.age, &mut c.victims, inside) {
                match victim {
                    Victim::Player(who) => harmed.push((who, amount, c.at, c.id)),
                    Victim::Mob(id) => {
                        harmed_mobs.push((id, i32::from(!c.from_dragon), c.at, c.id));
                    }
                }
            }
            true
        });
        self.breath_clouds
            .restore(clouds, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
        let nbt = |g: &mut Self, cloud| {
            g.predicate_nbt(|g| g.command_target_nbt(super::commands::Target::Cloud(cloud)))
                .map(std::sync::Arc::new)
        };
        for (who, amount, at, id) in harmed {
            let cloud = horizon_client::health::Attack {
                position: Some(at),
                direct_nbt: nbt(self, id),
                ..Default::default()
            };
            self.as_fight_player(who, |g| {
                g.with_attack(cloud, |g| {
                    g.dragon_hurts_player("minecraft:indirect_magic", amount);
                });
            });
        }
        for (id, amplifier, at, cloud) in harmed_mobs {
            let nbt = nbt(self, cloud);
            self.breath_affect_mob(id, amplifier, at, nbt);
        }
    }
}

/// `DragonDeathPhase.doClientTick`'s puff offset from the dragon: three of
/// its draws widened from the float rolls, `(nextFloat() - 0.5) * 8`,
/// `* 4` and `* 8`.
fn dying_puff_offset(random: &mut LegacyRandom) -> [f64; 3] {
    [
        f64::from((random.next_float() - 0.5) * 8.0),
        f64::from((random.next_float() - 0.5) * 4.0),
        f64::from((random.next_float() - 0.5) * 8.0),
    ]
}

/// `DragonLandingPhase.doClientTick` and `DragonSittingFlamingPhase.doClientTick`:
/// the dragon-breath particles one tick of `doClientTick` spawns at the head, as
/// (position, velocity) pairs. `look` is `EnderDragon.getHeadLookVector(1)`
/// normalised, `head` the head part's centre (`getY(0.5)`), `motion` the
/// dragon's `getDeltaMovement`, and `random` the stream the jitter comes from.
/// Both phases rotate `look` by a quarter turn and throw the result away, so
/// every puff of a fan leaves along the same line; a flaming dragon walks down
/// that line in six steps.
fn breath_puffs(
    phase: &Phase,
    look: [f64; 3],
    head: [f64; 3],
    motion: [f64; 3],
    random: &mut LegacyRandom,
) -> Vec<([f64; 3], [f64; 3])> {
    // A puff's start: the head's centre jittered by `nextGaussian() / 2`.
    let jitter = |random: &mut LegacyRandom| {
        [
            head[0] + random.next_gaussian() / 2.0,
            head[1] + random.next_gaussian() / 2.0,
            head[2] + random.next_gaussian() / 2.0,
        ]
    };
    match phase {
        // Eight a tick, along `-look * 0.08F` (0.3 for the vertical part) plus
        // the dragon's own motion.
        Phase::Landing { .. } => (0..8)
            .map(|_| {
                (
                    jitter(random),
                    [
                        -look[0] * f64::from(0.08_f32) + motion[0],
                        -look[1] * f64::from(0.3_f32) + motion[1],
                        -look[2] * f64::from(0.08_f32) + motion[2],
                    ],
                )
            })
            .collect(),
        // Every second tick of the first ten: eight starts, each a fan of six
        // puffs down the look line, the vertical part of the speed once.
        Phase::Flaming { ticks } if ticks % 2 == 0 && *ticks < 10 => {
            let mut puffs = Vec::with_capacity(48);
            for _ in 0..8 {
                let at = jitter(random);
                for j in 0..6 {
                    let j = f64::from(j);
                    puffs.push((
                        at,
                        [
                            -look[0] * f64::from(0.08_f32) * j,
                            -look[1] * f64::from(0.6_f32),
                            -look[2] * f64::from(0.08_f32) * j,
                        ],
                    ));
                }
            }
            puffs
        }
        _ => Vec::new(),
    }
}
