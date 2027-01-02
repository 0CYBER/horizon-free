// Ender dragon damage, part hitboxes, knockback, explosions, and kill credit.

/// Whether `EndCrystal.hurtServer` creates a blast before notifying the fight.
#[derive(Clone, Copy, PartialEq)]
enum CrystalDamage {
    Direct,
    Explosion,
}
/// What `EnderDragon.hurt` made of a hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hurt {
    /// It returned true; `full` when it was a new hit, not just the excess
    /// over the last one (the hurt sound and animation).
    Landed { full: bool },
    /// It returned false (dying, too little damage, fire on a part).
    Refused,
    /// A perched dragon's `onHurt` took a projectile's damage away (and set
    /// it alight for a second).
    Shrugged,
}
/// The dragon's body among its parts (head, neck, body, ...).
const BODY: usize = 2;
struct DragonHitOrigin {
    source: HurtSource<'static>,
    from: Option<Vec3>,
    through_part: bool,
}

/// The level's damage tags for one hit. A pack can replace
/// `always_hurts_ender_dragons` independently of `is_explosion`.
#[derive(Clone, Copy)]
struct DamageTags {
    fire: bool,
    bypasses_invulnerability: bool,
    crystal_damage: CrystalDamage,
    always_hurts_dragon: bool,
    blocked_on_perch: bool,
    no_knockback: bool,
}
impl DamageTags {
    fn of(catalog: &horizon_world::damage_source::Catalog, name: &str) -> Self {
        let id = catalog.id(name);
        let tagged = |tag| id.is_some_and(|id| catalog.in_tag(id, tag));
        Self {
            fire: tagged("minecraft:is_fire"),
            bypasses_invulnerability: tagged("minecraft:bypasses_invulnerability"),
            crystal_damage: if tagged("minecraft:is_explosion") {
                CrystalDamage::Explosion
            } else {
                CrystalDamage::Direct
            },
            always_hurts_dragon: tagged("minecraft:always_hurts_ender_dragons"),
            blocked_on_perch: tagged("minecraft:cannot_hurt_perching_ender_dragon"),
            no_knockback: tagged("minecraft:no_knockback"),
        }
    }

    fn crystal_immune(self, invulnerable: bool, creative: bool) -> bool {
        self.fire || (invulnerable && !creative && !self.bypasses_invulnerability)
    }
}
/// `Vec3.normalize`: zero under a length of `1.0E-5F`.
fn vanilla_normalize(v: glam::DVec3) -> glam::DVec3 {
    let len = v.length();
    if len < f64::from(1.0e-5_f32) {
        glam::DVec3::ZERO
    } else {
        v / len
    }
}

impl Dragon {
    /// `EnderDragonPart.hurtServer`: `isInvulnerableToBase` refuses fire
    /// (the dragon's type is fire immune) before `EnderDragon.hurt`.
    /// Gameplay calls `hurt_part_with`; this is the no-attacker form the
    /// tests use.
    #[cfg(test)]
    fn hurt_part(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        kind: DamageKind,
    ) -> Hurt {
        self.hurt_part_from(level, part, damage, counts, kind, None, false)
    }
    /// `hurt_part` with the melee attacker's position (`DamageSource.getSourcePosition`,
    /// the direct entity's feet). `None` for a hit that is not a player's melee.
    #[cfg(test)]
    fn hurt_part_from(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        kind: DamageKind,
        from: Option<Vec3>,
        invulnerability_checked: bool,
    ) -> Hurt {
        self.hurt_part_with(
            level,
            part,
            damage,
            counts,
            tests::part_tags(kind),
            from,
            invulnerability_checked,
            true,
        )
    }
    /// `hurt_part_from` with `apply_killing_blow` deferred to `Game` when running
    /// `LivingEntity.die` hooks (`living_death`, `mob_died`, `living_death_post`).
    fn hurt_part_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        tags: DamageTags,
        from: Option<Vec3>,
        invulnerability_checked: bool,
        apply_killing_blow: bool,
    ) -> Hurt {
        // The game-level invulnerability hook includes the part's fire immunity in
        // vanilla's answer. Only the standalone test adapter still needs this guard.
        if tags.fire && !invulnerability_checked {
            return Hurt::Refused;
        }
        self.hurt_from_with(
            level,
            part,
            damage,
            counts,
            tags.blocked_on_perch,
            from.filter(|_| !tags.no_knockback),
            invulnerability_checked,
            apply_killing_blow,
        )
    }
    /// `EnderDragon.hurt(part, source, damage)`: whether the hit landed
    /// (an arrow is spent, else it turns back). `counts` is the source
    /// `reallyHurt` takes when `source.getEntity() instanceof Player` or its
    /// type always hurts dragons (explosions), and none otherwise; `shrugged`
    /// a type a perched dragon shrugs off (`AbstractDragonSittingPhase.onHurt`).
    #[cfg(test)]
    fn hurt(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
    ) -> Hurt {
        self.hurt_from(level, part, damage, counts, shrugged, None, false)
    }
    /// Whether the phase, part scaling and source guards reach LivingEntity.
    fn reaches_base_check(&self, part: usize, damage: f32, counts: bool, shrugged: bool) -> bool {
        let damage = if part != 0 && part != 1 {
            damage / 4.0 + damage.min(1.0)
        } else {
            damage
        };
        self.alive()
            && !matches!(self.phase, Phase::Dying { .. })
            && !(shrugged && self.phase.perched())
            && damage >= 0.01
            && counts
    }
    #[cfg(test)]
    fn hurt_from(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
        from: Option<Vec3>,
        invulnerability_checked: bool,
    ) -> Hurt {
        self.hurt_from_with(
            level,
            part,
            damage,
            counts,
            shrugged,
            from,
            invulnerability_checked,
            true,
        )
    }
    /// `EnderDragon.handleKillingBlow`: a non-sitting dragon flies its dying
    /// flight at health 1; a sitting dragon stays at 0 health for `tickDeath`.
    fn handle_killing_blow(&mut self) {
        if self.phase.sitting() {
            self.health = 0.0;
        } else {
            self.health = 1.0;
            self.request_phase(Phase::Dying {
                target: None,
                time: 0,
            });
        }
    }
    fn hurt_from_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
        from: Option<Vec3>,
        invulnerability_checked: bool,
        apply_killing_blow: bool,
    ) -> Hurt {
        if matches!(self.phase, Phase::Dying { .. }) || !self.alive() {
            return Hurt::Refused;
        }
        if shrugged && self.phase.perched() {
            return Hurt::Shrugged;
        }
        let mut damage = damage;
        if part != 0 && part != 1 {
            damage = damage / 4.0 + damage.min(1.0);
        }
        if damage < 0.01 {
            return Hurt::Refused;
        }
        let Some(source) = counts else {
            return Hurt::Landed { full: false };
        };
        if !invulnerability_checked
            && level.invulnerability_check(
                horizon_client::health::Hurting::Dragon(self.id as i32, source),
                false,
            )
        {
            return Hurt::Landed { full: false };
        }
        let before = self.health;
        // reallyHurt: LivingEntity.hurtServer, past its guards: the hit's damage sequence
        // starts, and `LivingIncomingDamageEvent` may change or cancel it. A canceled hit
        // still returns true.
        let mut container = DamageContainer::new(damage);
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        // The dragon's head turns with its body and never pitches.
        let view = horizon_world::view_direction::view_vector(0.0, self.yaw);
        let victim = mod_api::entity::health::Victim {
            position: [self.position.x, self.position.y, self.position.z],
            view: [view.x, view.y, view.z],
        };
        let max_health = level
            .attributes()
            .map_or(MAX_HEALTH, |catalog| self.max_health(catalog));
        // The level does not own the dragon, so its hit hands the incoming hook the hurt
        // entity's snapshot itself.
        let mut hit_level = level.reborrow().with_victim(self.living_body(max_health));
        if hit_level.hears_incoming_damage() {
            hit_level.set_hit_entity(mod_api::HitEntity::new(
                self.id as i32,
                self.position,
                self.health,
                max_health,
                0.0,
                self.alive(),
            ));
        }
        let canceled = hit_level.incoming_canceled(hurting, victim, &mut container);
        // A hook that cancels the hit may still push. What it wrote to others waits for the game
        // (`Game::hurt_dragon_part_at`).
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        if canceled {
            return Hurt::Landed { full: false };
        }
        damage = container.new_damage();
        if damage < 0.0 {
            damage = 0.0;
        }
        // LivingEntity.applyItemBlocking: the dragon raises nothing, but a native
        // mod may block for it.
        if damage > 0.0 {
            let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
            let block = horizon_client::health::no_block(damage);
            let blocked = level
                .shield_block(hurting, damage, block)
                .map_or(0.0, |b| b.blocked_damage);
            level.apply_own_hit_writes(self.id, &mut self.velocity, None);
            damage -= blocked;
            container.record_block(blocked);
        }
        if !damage.is_finite() {
            damage = f32::MAX;
        }
        // LivingEntity.hurtServer: within the cooldown only what exceeds the last hit.
        let window = self.invulnerable > 10;
        container.record_should_cause_side_effects(!window);
        let mut dealt = if window {
            if damage <= self.last_hurt {
                return Hurt::Landed { full: false };
            }
            container.reduce(
                Reduction::Invulnerability,
                damage,
                self.last_hurt,
                damage - self.last_hurt,
                true,
            )
        } else {
            damage
        };
        if window {
            container.set_post_attack_invulnerability_ticks(self.invulnerable);
        }
        // LivingEntity.actuallyHurt: the dragon wears no armor and takes no effects, so
        // nothing reduces the hit before Pre.
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        container.enter_pre(dealt);
        level
            .reborrow()
            .with_victim(self.living_body(max_health))
            .damage_pre(hurting, &mut container);
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        dealt = container.capture_inflicted();
        self.health -= dealt;
        container.record_health_damage(dealt);
        self.last_hurt = damage + container.pre_change();
        self.invulnerable = container.post_attack_invulnerability_ticks();
        if !window {
            self.hurt_time = 10;
        }
        let full = !window;
        if self.health <= 0.0 {
            if apply_killing_blow {
                self.handle_killing_blow();
            } else {
                // `LivingEntity.setHealth` clamps at 0 before `LivingEntity.die`.
                self.health = 0.0;
            }
        }
        // `LivingEntity.hurtServer` calls `dealDefaultKnockback` (strength
        // `0.4F`) on a full hit, before `EnderDragon.hurt` adds sitting damage
        // and maybe takes off. Damage tagged `#no_knockback` omits `from`.
        // The blast's own push is separate (`explosion_knockback`).
        if full && let Some(from) = from {
            self.knockback(
                level,
                f64::from(0.4_f32),
                from.x - self.position.x,
                from.z - self.position.z,
                source,
            );
        }
        // The last of `LivingEntity.hurtServer` (`reallyHurt`'s `super.hurtServer`):
        // `LivingDamageEvent.Post`, health taken or not.
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        level
            .reborrow()
            .with_victim(self.living_body(max_health))
            .damage_post(hurting, &container);
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        if self.phase.sitting() {
            self.sitting_damage += before - self.health.max(0.0);
            if self.sitting_damage > 0.25 * MAX_HEALTH {
                self.sitting_damage = 0.0;
                self.request_phase(Phase::Takeoff {
                    first: true,
                    path: None,
                    target: None,
                });
            }
        }
        Hurt::Landed { full }
    }
    fn living_body(&self, max_health: f32) -> horizon_client::health::LivingBody<'_> {
        horizon_client::health::LivingBody::Dragon(horizon_client::health::SimpleBody {
            entity_id: self.id as i32,
            health: self.health,
            max_health,
            no_ai: self.no_ai,
            live: &self.live,
            equipment: &self.equipment,
            attachments: None,
        })
    }
    /// `EnderDragon.knockback`: `LivingEntity.knockback` only when the phase
    /// is not sitting. `(xd, zd)` points at the hit (`dealDefaultKnockback`:
    /// the source position minus this position). Knockback resistance is the
    /// mob default, 0. `noPhysics` never sets `onGround`, so the vertical
    /// component stays.
    fn knockback(
        &mut self,
        level: &mut DamageLevel<'_>,
        power: f64,
        xd: f64,
        zd: f64,
        source: HurtSource<'_>,
    ) {
        if self.phase.sitting() {
            return;
        }
        let mut knock = horizon_client::health::Knock {
            strength: power,
            x: xd,
            z: zd,
        };
        if level.knockback_canceled(
            horizon_client::health::Hurting::Dragon(self.id as i32, source),
            &mut knock,
        ) {
            return;
        }
        let horizon_client::health::Knock {
            strength: power,
            x: mut xd,
            z: mut zd,
        } = knock;
        if power <= 0.0 {
            return;
        }
        while xd * xd + zd * zd < f64::from(1.0e-5_f32) {
            xd = (self.random.next_double() - self.random.next_double()) * 0.01;
            zd = (self.random.next_double() - self.random.next_double()) * 0.01;
        }
        let len = (xd * xd + zd * zd).sqrt();
        let (kx, kz) = (xd / len * power, zd / len * power);
        let v = self.velocity;
        self.velocity = Vec3::new(v.x / 2.0 - kx, v.y, v.z / 2.0 - kz);
    }
    /// `ServerExplosion.hurtEntities` on the dragon: the dragon itself (its
    /// body takes it), then each part, in `Level.getEntities` order, each by
    /// its distance and how much of its box the blast sees (`exposure`).
    fn explosion_hits(
        &self,
        center: [f64; 3],
        radius: f32,
        exposure: impl Fn(Aabb) -> f32,
    ) -> Vec<(usize, f32)> {
        let diameter = f64::from(radius * 2.0);
        let dist = |p: Vec3| {
            ((p.x - center[0]).powi(2) + (p.y - center[1]).powi(2) + (p.z - center[2]).powi(2))
                .sqrt()
                / diameter
        };
        let p = self.position;
        let whole = Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        );
        std::iter::once((2, p, whole))
            .chain((0..8).map(|i| (i, self.parts[i].0, self.part_box(i))))
            .filter_map(|(part, at, b)| {
                let d = dist(at);
                (d <= 1.0).then(|| {
                    let pow = (1.0 - d) * f64::from(exposure(b));
                    (
                        part,
                        ((pow * pow + pow) / 2.0 * 7.0 * diameter + 1.0) as f32,
                    )
                })
            })
            .collect()
    }
    /// `ServerExplosion.hurtEntities` knockback on the dragon itself:
    /// `pushFromExplosion` adds `(1 - dist) * exposure` along the blast to
    /// its eye to the motion (`Entity.push`); the parts are not pushed.
    pub(super) fn whole_box(&self) -> Aabb {
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        )
    }
    pub(super) fn explosion_knockback(
        &self,
        center: [f64; 3],
        radius: f32,
        exposure: f32,
    ) -> Option<[f64; 3]> {
        let diameter = f64::from(radius * 2.0);
        let p = self.position;
        let at = |y: f64| [p.x - center[0], y - center[1], p.z - center[2]];
        let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let dist = len(at(p.y)) / diameter;
        if dist > 1.0 {
            return None;
        }
        // The dragon's eye is 0.85 of its 8 block height, in floats.
        let away = at(p.y + f64::from(8.0f32 * 0.85f32));
        let l = len(away);
        // `Vec3.normalize` gives zero below 1.0E-5F, then `scale(power)`.
        if l < 9.999_999_747_378_752e-6 {
            return Some([0.0; 3]);
        }
        let power = (1.0 - dist) * f64::from(exposure);
        Some(away.map(|d| d / l * power))
    }
}

/// The source `reallyHurt` takes from a hit `by` the player of that entity
/// id: `DamageSources.explosion(crystal, player)` is `player_explosion` with
/// a player behind it, who is the causing entity, and the direct one of a
/// melee hit. A projectile is the direct entity only when the damage type
/// names one; `magic()` (an ownerless wither skull) does not.
fn hurt_source(kind: DamageKind, by: Option<i32>, direct: Option<i32>) -> HurtSource<'static> {
    let causing = by.unwrap_or(0);
    let damage_type = super::creatures::damage_type(kind, by.is_some());
    let projectile = direct.filter(|_| horizon_client::health::names_its_projectile(damage_type));
    HurtSource {
        damage_type,
        causing,
        direct: projectile.unwrap_or(if super::creatures::melee(kind) {
            causing
        } else {
            0
        }),
        position: None,
    }
}

impl Game<'_> {
    /// Targets for projectiles: the first dragon keeps the reserved local ids;
    /// extra dragons use their real part entity ids.
    pub(in crate::game) fn special_targets(&self) -> Vec<(u32, Aabb)> {
        let mut out = Vec::new();
        for (index, d) in self.dragon.iter().enumerate().filter(|(_, d)| d.alive()) {
            let base = if index == 0 {
                SPECIAL
            } else {
                d.id.saturating_add(1)
            };
            for i in 0..8 {
                out.push((base + i as u32, d.part_box(i)));
            }
        }
        for (i, c) in self.crystals.iter().enumerate() {
            let p = c.position;
            out.push((
                CRYSTAL_IDS + i as u32,
                Aabb::new(
                    Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
                    Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
                ),
            ));
        }
        out
    }
    /// `ServerLevel.dragonParts`: where the part with that entity id is
    /// and its box.
    pub(super) fn dragon_part(&self, id: u32) -> Option<(Vec3, Aabb)> {
        let (d, i) = self.resident_dragon_part(id)?;
        d.alive().then(|| d.part_geometry(i))
    }
    /// The dragon the level holds and the index (`getSubEntities` order) of
    /// its part with that entity id, while the dragon is there, dying or
    /// not: a part is an entity for as long as its parent is.
    pub(super) fn resident_dragon_part(&self, id: u32) -> Option<(&Dragon, usize)> {
        self.resident_dragon_part_source(id)
    }
    /// Damage to a special id (from projectiles and melee): what the
    /// dragon part or crystal made of it. `direct` is the projectile that hit.
    pub(in crate::game) fn hit_special(
        &mut self,
        id: u32,
        amount: f32,
        by_player: bool,
        kind: DamageKind,
        direct: Option<&Projectile>,
    ) -> Hurt {
        if id >= CRYSTAL_IDS {
            // EndCrystal.hurtServer: false while invulnerable and for fire
            // (its type is fire immune), else it blows up.
            let index = (id - CRYSTAL_IDS) as usize;
            let Some(crystal) = self.crystals.get(index) else {
                return Hurt::Refused;
            };
            let crystal_id = crystal.id;
            let causing = if by_player { self.own_entity_id() } else { 0 };
            let damage_type = super::creatures::damage_type(kind, by_player);
            let tags = DamageTags::of(&self.health_resources.damage, damage_type);
            let vanilla = tags.crystal_immune(crystal.invulnerable, by_player && self.creative);
            let source = HurtSource {
                damage_type,
                causing,
                direct: direct.map_or(causing, |projectile| projectile.id as i32),
                position: direct.map(|projectile| {
                    [
                        projectile.position.x,
                        projectile.position.y,
                        projectile.position.z,
                    ]
                }),
            };
            if self.native_nonliving_invulnerable(
                crystal_id,
                "minecraft:end_crystal",
                source,
                vanilla,
            ) {
                return Hurt::Refused;
            }
            let by = by_player.then(|| self.acting_player());
            // A listener may allow a hit on an otherwise invulnerable crystal.
            self.crystals[index].invulnerable = false;
            self.destroy_crystal(index, by, tags.crystal_damage);
            Hurt::Landed { full: true }
        } else if let Some((dragon, part)) = self.hit_dragon_part(id).map(|(d, i)| (d.id, i)) {
            let by = by_player.then(|| self.acting_player());
            self.with_dragon(dragon, |game| {
                game.hurt_dragon_part(part, amount, by, kind, direct)
            })
            .unwrap_or(Hurt::Refused)
        } else {
            Hurt::Refused
        }
    }
    /// The player behind a damage source (`source.getEntity() instanceof Player`).
    fn command_player(&self, cause: Option<Target>) -> Option<FightWho> {
        match cause {
            Some(Target::Player) => Some(self.acting_player()),
            Some(Target::Guest(conn)) => Some(FightWho::Guest(conn)),
            _ => None,
        }
    }
    /// `DamageCommand` on the dragon: `EnderDragon.hurtServer` is `hurt(body, ...)`, so a
    /// quarter plus up to 1. `reallyHurt` runs only with a player behind the source or an
    /// `#always_hurts_ender_dragons` type, and its `LivingEntity.hurtServer` refuses fire (the dragon is fire
    /// immune); `hurt` succeeds either way unless the dragon is dying or the hit is under 0.01.
    /// `by` is the direct entity, `cause` the causing one (`by` without `from`), and `from`
    /// the source position (`at`, else the direct entity's), which `dealDefaultKnockback`
    /// pushes away from for a type not in `#no_knockback`.
    pub(in crate::game) fn command_damage_dragon(
        &mut self,
        id: u32,
        amount: f32,
        ty: &str,
        kind: DamageKind,
        (by, cause, from): (Option<Target>, Option<Target>, Option<Vec3>),
    ) -> bool {
        self.with_dragon(id, |game| {
            game.command_damage_dragon_acted_on(id, amount, ty, kind, (by, cause, from))
        })
        .unwrap_or(false)
    }

    fn command_damage_dragon_acted_on(
        &mut self,
        id: u32,
        amount: f32,
        ty: &str,
        kind: DamageKind,
        (by, cause, from): (Option<Target>, Option<Target>, Option<Vec3>),
    ) -> bool {
        let player = self.command_player(cause);
        let Some(dragon) = self.dragon.get(id) else {
            return false;
        };
        // Several command types share a combat kind (e.g. thrown and mob_projectile).
        // Keep the registry name for the tags, damage hooks and last damage source.
        let Some(kind) = self.dragon_damage_kind(ty, kind, player) else {
            return false;
        };
        let source = HurtSource {
            damage_type: super::creatures::damage_type(kind, player.is_some()),
            causing: cause.and_then(|t| self.network_entity_id(t)).unwrap_or(0),
            direct: by.and_then(|t| self.network_entity_id(t)).unwrap_or(0),
            position: from.map(|p| p.components()),
        };
        // Projectile.calculateHorizontalHurtKnockbackDirection follows the
        // projectile's motion. Potions and fireworks push from their position.
        let velocity = match by {
            Some(Target::Projectile(id)) => self
                .creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .filter(|p| {
                    !matches!(
                        p.kind,
                        horizon_client::projectiles::ProjectileKind::Potion(..)
                    )
                })
                .map(|p| p.velocity),
            Some(Target::Trident(id)) => self
                .tridents
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.velocity),
            _ => None,
        };
        let knock = velocity.map(|v| dragon.position.subtract(v)).or(from);
        let hurt = self.hurt_dragon_part_at(
            BODY,
            amount,
            player,
            kind,
            DragonHitOrigin {
                source,
                from: Some(knock.unwrap_or(dragon.position)),
                through_part: false,
            },
        );
        if hurt == Hurt::Shrugged
            && let Some(direct) = by
        {
            self.ignite_dragon_source(direct);
        }
        matches!(hurt, Hurt::Landed { .. })
    }

    fn dragon_damage_kind(
        &self,
        ty: &str,
        kind: DamageKind,
        player: Option<FightWho>,
    ) -> Option<DamageKind> {
        if super::creatures::damage_type(kind, player.is_some()) == ty {
            Some(kind)
        } else {
            horizon_client::mobs::NamedDamage::registered(&self.health_resources.damage, ty)
                .map(DamageKind::Named)
        }
    }

    /// `AbstractDragonSittingPhase.onHurt`: ignite the direct entity for a second.
    /// `Entity.igniteForTicks` clears freezing even when a longer burn wins.
    fn ignite_dragon_source(&mut self, direct: Target) {
        match direct {
            Target::Player | Target::Guest(_) => {
                if let Some(player) = self.native_player_body_mut(direct) {
                    let _ = player.ignite_for_ticks(20);
                }
            }
            Target::Mob(id) => {
                if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                    mob.ignite_for_ticks(20);
                    mob.needs_sync = true;
                }
            }
            Target::Cart(id) => {
                if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                    self.ignite_cart(id, i, 20);
                }
            }
            _ => {
                if !self.update_entity_base(direct, |s| s.fire_ticks = s.fire_ticks.max(20)) {
                    return;
                }
                if let Target::Boat(id) = direct
                    && let Some(i) = self.boats.iter().position(|b| b.id == id)
                {
                    self.boats.update(i, |b| b.ticks_frozen = 0);
                }
                if let Some(id) = super::native_entities::target_id(direct)
                    && let Some(Tag::Compound(data)) = self.persist.raw.get_mut(&id)
                {
                    super::boats::put_ticks_frozen(data, 0);
                }
            }
        }
    }

    /// `DamageCommand` on an End crystal: `EndCrystal.hurtServer`. `isInvulnerableToBase`
    /// refuses an `Invulnerable` crystal unless the type bypasses it or a creative player is
    /// behind it, and fire; the dragon's own damage is refused too. Else the crystal is removed,
    /// and blows up unless the damage is an explosion.
    pub(super) fn command_damage_crystal(
        &mut self,
        id: u32,
        ty: &str,
        direct: Option<Target>,
        cause: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let Some(index) = self.crystals.iter().position(|c| c.id == id) else {
            return false;
        };
        let tags = DamageTags::of(&self.health_resources.damage, ty);
        let vanilla = tags.crystal_immune(
            self.crystals[index].invulnerable,
            self.creative_source_of(cause),
        );
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => {
                crate::game::native_entities::target_id(target).map_or(0, |id| id as i32)
            }
            None => 0,
        };
        let source = HurtSource {
            damage_type: ty,
            causing: entity_id(cause),
            direct: entity_id(direct),
            position,
        };
        if self.native_nonliving_invulnerable(id, "minecraft:end_crystal", source, vanilla)
            || matches!(cause, Some(Target::Dragon(_)))
        {
            return false;
        }
        // destroy_crystal keeps a crystal invulnerable to everything else.
        self.crystals[index].invulnerable = false;
        let player = self.command_player(cause);
        self.destroy_crystal(index, player, tags.crystal_damage);
        true
    }
    /// `hurt_dragon_part` with no projectile behind the hit.
    fn hurt_dragon(
        &mut self,
        part: usize,
        damage: f32,
        by: Option<FightWho>,
        kind: DamageKind,
    ) -> Hurt {
        self.hurt_dragon_part(part, damage, by, kind, None)
    }
    /// `EnderDragonPart.hurtServer` on the dragon in the level. `by` is the
    /// player behind the hit, remembered for the kill credit.
    fn hurt_dragon_part(
        &mut self,
        part: usize,
        damage: f32,
        by: Option<FightWho>,
        kind: DamageKind,
        direct: Option<&Projectile>,
    ) -> Hurt {
        // `LivingEntity.dealDefaultKnockback`: the attacker's feet for melee,
        // the horizontal direction of travel for a projectile.
        let source = hurt_source(
            kind,
            by.map(|who| self.fight_entity(who)),
            direct.map(|p| p.id as i32),
        );
        let from = if let Some(shot) = direct.filter(|_| source.direct != 0) {
            self.dragon
                .as_ref()
                .map(|d| d.position.subtract(shot.velocity))
        } else if super::creatures::melee(kind) {
            self.player.as_ref().map(|p| p.position)
        } else {
            None
        };
        let taken = |g: &Self| {
            g.dragon
                .as_ref()
                .map(|d| (d.id, d.invulnerable, d.last_hurt))
        };
        let before = taken(self);
        let hurt = self.hurt_dragon_part_at(
            part,
            damage,
            by,
            kind,
            DragonHitOrigin {
                source,
                from,
                through_part: true,
            },
        );
        // The arrow in flight is held by its caller, which handles its ignition.
        if hurt == Hurt::Shrugged
            && direct.is_none()
            && super::creatures::melee(kind)
            && by.is_some()
        {
            self.ignite_dragon_source(Target::Player);
        }
        // The end of `LivingEntity.hurtServer`: PLAYER_HURT_ENTITY with the part's
        // damage, whole also when the damage cooldown let only its excess through.
        // A hit that returned early left the cooldown as it was.
        if let Some((id, _, amount)) = taken(self).filter(|now| Some(*now) != before)
            && by == Some(self.acting_player())
            && (direct.is_some() || super::creatures::melee(kind))
        {
            let victim = self.entity_view_of(Target::Dragon(id));
            let direct = direct.map(|p| {
                self.projectile_view(p.entity_type(), p.position, |g| g.projectile_nbt(p))
            });
            self.player_hit(
                &victim,
                super::creatures::damage_type(kind, true),
                direct,
                amount,
            );
        }
        hurt
    }
    /// The parts a player's spear can hit (`PiercingWeapon.canHitEntity`), with
    /// their ids for `hit_special`: all of a dragon's, unless it is the player's
    /// root vehicle.
    pub(super) fn stabbable_dragon_parts(&self) -> Vec<(u32, Aabb)> {
        // Before `special_targets`, which also lists every End crystal.
        if self.dragon.is_none() {
            return Vec::new();
        }
        let own = (self.own_entity_id() as u32, self.riding);
        let mut parts = self.special_targets();
        parts.retain(|(id, _)| {
            *id < CRYSTAL_IDS
                && self.hit_dragon_part(*id).is_some_and(|(d, _)| {
                    !super::spear::shares_root_vehicle(&self.mobs, own, (d.id, None))
                })
        });
        parts
    }
    /// The id for `hit_special` of the body of the dragon `id`, which
    /// `EnderDragon.hurtServer` hurts.
    pub(super) fn dragon_body_id(&self, id: u32) -> Option<u32> {
        let index = self.dragon.iter().position(|d| d.id == id)?;
        let first = if index == 0 { SPECIAL } else { id + 1 };
        Some(first + BODY as u32)
    }
    /// `Player.causeExtraKnockback` on the dragon `id` itself, from a stab of
    /// the acting player: a push of `strength` against `(xd, zd)`.
    pub(super) fn stab_push_dragon(&mut self, id: u32, strength: f32, (xd, zd): (f64, f64)) {
        let source = hurt_source(DamageKind::Spear, Some(self.own_entity_id()), None);
        self.with_dragon(id, |game| {
            let level = super::entity::damage_level_of!(game, scoped);
            if let Some(d) = game.dragon.as_mut() {
                d.knockback(level, f64::from(strength), xd, zd, source);
            }
        });
    }
    /// `hurt_dragon_part` with the position a full hit's knockback pushes away from.
    fn hurt_dragon_part_at(
        &mut self,
        part: usize,
        damage: f32,
        by: Option<FightWho>,
        kind: DamageKind,
        origin: DragonHitOrigin,
    ) -> Hurt {
        let hit_source = origin.source;
        let tags = DamageTags::of(&self.health_resources.damage, hit_source.damage_type);
        let counts = by.is_some() || tags.always_hurts_dragon;
        let source = counts.then_some(hit_source);
        let Some(dragon) = self.dragon.as_ref() else {
            return Hurt::Refused;
        };
        // A part refuses fire before the phase runs. A direct hit on the body
        // reaches the dragon's own immunity only after that phase and the source check.
        if origin.through_part && tags.fire {
            return Hurt::Refused;
        }
        if dragon.reaches_base_check(part, damage, counts, tags.blocked_on_perch) {
            let id = dragon.id;
            let attacker = by.map(|who| match who {
                FightWho::Guest(conn) if who != self.acting_player() => Target::Guest(conn),
                _ => Target::Player,
            });
            let saved = self.saved_refuses_damage(
                id,
                hit_source.damage_type,
                self.creative_source_of(attacker),
            );
            let level = super::entity::damage_level_of!(self, scoped);
            if level.invulnerability_check(
                horizon_client::health::Hurting::Dragon(id as i32, hit_source),
                saved || tags.fire,
            ) {
                // EnderDragon.hurt still returns true when reallyHurt absorbs fire.
                return if tags.fire && !saved {
                    Hurt::Landed { full: false }
                } else {
                    Hurt::Refused
                };
            }
        }
        let Some(d) = self.dragon.as_mut() else {
            return Hurt::Refused;
        };
        let was_down = d.down();
        let (cooldown, last_hurt) = (d.invulnerable, d.last_hurt);
        let level = super::entity::damage_level_of!(self, scoped);
        let hurt = d.hurt_part_with(level, part, damage, source, tags, origin.from, true, false);
        for write in level.take_hit_writes() {
            self.apply_hit_write(write);
        }
        let Some(d) = self.dragon.as_mut() else {
            return hurt;
        };
        // LivingEntity.hurtServer: damage that is applied sets lastHurtByPlayer
        // (100 ticks); a hit the damage cooldown absorbs returns before that.
        if counts
            && matches!(hurt, Hurt::Landed { .. })
            && (d.invulnerable != cooldown || d.last_hurt != last_hurt)
            && let Some(who) = by
        {
            d.hurt_by_player = Some((who, d.ticks));
        }
        let killing_blow = !was_down && !d.alive();
        let dragon_id = d.id;
        if killing_blow {
            self.finish_dragon_killing_blow(dragon_id, hit_source, kind, by);
        } else {
            self.settle_dragon_phases();
        }
        let silent = self.dragon_silent();
        let play_hurt = self
            .combat
            .attack()
            .plays_hurt_sound(Some(self.items()), hit_source.damage_type);
        let Some(d) = self.dragon.as_mut() else {
            return hurt;
        };
        if hurt == (Hurt::Landed { full: true }) {
            // Mob.playHurtSound: the ambient sound clock starts again.
            d.ambient_time = -AMBIENT_INTERVAL;
            let at = [d.position.x, d.position.y, d.position.z];
            // LivingEntity.getHurtSoundForDamage precedes makeSound's pitch
            // draw. A silent entity still draws it for an untagged hit.
            if play_hurt {
                let pitch = 0.8 + self.world.random.next_float() * 0.3;
                if !silent {
                    self.audio
                        .play("minecraft:entity.ender_dragon.hurt", Some(at), 5.0, pitch);
                }
            }
            if kind == DamageKind::Thorns {
                self.audio
                    .play("minecraft:enchant.thorns.hit", Some(at), 1.0, 1.0);
            }
            if let Some(s) = source {
                d.last_source = Some((
                    s.damage_type,
                    (s.causing != 0).then_some(s.causing),
                    (s.direct != 0).then_some(s.direct),
                ));
            } else {
                d.last_source = Some(("minecraft:generic", None, None));
            }
        }
        hurt
    }
    /// `LivingEntity.die` for the ender dragon: fires `living_death` (and
    /// `mob_died` if not cancelled) before kill credit and `handleKillingBlow`,
    /// then `living_death_post` at the end. Cancelling skips credit, the dying
    /// flight and `living_death_post`.
    fn finish_dragon_killing_blow(
        &mut self,
        dragon_id: u32,
        hit_source: HurtSource<'_>,
        kind: DamageKind,
        by: Option<FightWho>,
    ) {
        let mut cancel = false;
        if crate::game::native_hooks::death_listened() {
            let weapon = self
                .combat
                .attack()
                .weapon_of(hit_source.direct)
                .cloned()
                .or_else(|| {
                    self.attack_of(hit_source.causing)
                        .weapon_of(hit_source.direct)
                        .cloned()
                })
                .and_then(|stack| stack.try_into_api().ok());
            self.native_living_death(
                dragon_id,
                "minecraft:ender_dragon",
                &hit_source,
                weapon.as_ref(),
                &mut cancel,
            );
        }
        if cancel {
            self.settle_dragon_phases();
            return;
        }
        self.fight.last_blow = Some((kind, by.is_some()));
        self.fight.last_blow_nbt = self.combat.attack().direct_nbt.clone();
        self.fight.last_blow_direct = self.fight.command_direct.clone();
        self.credit_dragon_kill();
        if let Some(d) = self.dragon.as_mut() {
            d.handle_killing_blow();
        }
        self.settle_dragon_phases();
        if mod_api::__private::listened(mod_api::HookId::LivingDeathPost) {
            let attacker = u32::try_from(hit_source.causing).unwrap_or(0);
            self.native_living_death_post(dragon_id, hit_source.damage_type, attacker);
        }
    }
    /// `LivingEntity.die`: `getKillCredit().awardKillScore`, for the player
    /// who hurt the dragon within the last 100 ticks. A guest's kill is
    /// theirs: their statistics, scores and advancements.
    fn credit_dragon_kill(&mut self) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let Some((who, _)) = d.hurt_by_player.filter(|(_, hit)| d.ticks - hit <= 100) else {
            return;
        };
        let view = horizon_client::advancements::EntityView {
            kind: "minecraft:ender_dragon".to_owned(),
            position: [d.position.x, d.position.y, d.position.z],
            ..Default::default()
        };
        let id = d.id;
        let blow = self.fight.last_blow.take();
        let nbt = self.fight.last_blow_nbt.take();
        let direct = self.fight.last_blow_direct.take();
        let guest = match who {
            // Another guest than the one acting: their state, as for a mob's kill.
            FightWho::Guest(conn) if self.lan_acting != Some(conn) => Some(conn),
            _ => None,
        };
        let credited = guest.is_some_and(|conn| {
            self.as_guest(conn, |g| {
                g.award_dragon_kill(id, &view, blow, nbt.clone(), direct.clone())
            })
            .is_some()
        });
        if !credited {
            self.award_dragon_kill(id, &view, blow, nbt, direct);
        }
    }
    /// `ServerPlayer.awardKillScore` for the dragon, on the killer's state.
    fn award_dragon_kill(
        &mut self,
        id: u32,
        view: &horizon_client::advancements::EntityView,
        blow: Option<(DamageKind, bool)>,
        nbt: Option<std::sync::Arc<horizon_core::nbt::Tag>>,
        direct: Option<(Option<String>, Option<[f64; 3]>)>,
    ) {
        self.award_stat("killed", "minecraft:ender_dragon", 1);
        self.award_custom_stat("mob_kills", 1);
        self.score_player_killed(super::commands::Target::Mob(id));
        // KilledTrigger: the damage source `die` was given.
        let blow = blow.map(|(kind, by_player)| {
            let mut view = self.damage_view(Damage {
                kind,
                attacker: by_player.then_some(Who::Player),
                from: None,
                attacker_species: None,
                direct: false,
                direct_on_fire: false,
            });
            // `damageSources().explosion(crystal, player)`: the crystal is the direct entity.
            if kind == DamageKind::Explosion {
                view.direct = Some(horizon_client::advancements::EntityView {
                    kind: "minecraft:end_crystal".to_owned(),
                    ..Default::default()
                });
                view.is_direct = false;
            }
            if let Some(explicit) = &direct {
                // `/damage ... by`: the source names the actual direct entity; it is
                // the causing one only when their types agree (`DamageSource.isDirect`).
                match &explicit.0 {
                    Some(ty) => {
                        let same = view.source.as_ref().is_some_and(|s| s.kind == *ty);
                        view.direct = if same {
                            view.source.clone()
                        } else {
                            Some(horizon_client::advancements::EntityView {
                                kind: ty.clone(),
                                position: explicit.1.unwrap_or_default(),
                                nbt: nbt.as_deref().cloned(),
                                ..Default::default()
                            })
                        };
                        view.is_direct = same;
                    }
                    None => {
                        view.direct = None;
                        view.is_direct = view.source.is_none();
                    }
                }
            } else if super::creatures::projectile_entity(kind).is_some()
                // The projectile that dealt the blow, as it hit.
                && let Some(direct) = view.direct.as_mut()
            {
                direct.nbt = nbt.as_deref().cloned();
            }
            view
        });
        self.trigger_killed(view, blow.as_ref());
    }
    /// Player melee on the dragon's parts or a crystal under the crosshair.
    /// The dragon part under the crosshair within reach: its id and distance.
    pub(super) fn dragon_hit(&self) -> Option<(u32, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(u32, f64)> = None;
        for (id, b) in self.special_targets() {
            // A mod's answer names the entity itself, not its reserved id here.
            let entity = match id.checked_sub(CRYSTAL_IDS) {
                Some(i) => self.crystals.get(i as usize).map(|c| c.id),
                None => (self.hit_dragon_part(id)).map(|(d, part)| d.id + 1 + part as u32),
            };
            if self.crosshair_skips(entity.unwrap_or(id)) {
                continue;
            }
            let (lo, hi) = (b.min_position(), b.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((id, t0));
            }
        }
        best
    }

    /// `DamageEntity.apply`: the dragon's own random, including when the
    /// wearer's mob source cannot take health from it.
    pub(super) fn dragon_effect_random(&mut self, id: u32) -> Option<f32> {
        self.dragon.get_mut(id).map(|d| d.random.next_float())
    }
    /// `EnderDragon.hurtServer`: Thorns hits the body part, so damage is
    /// quartered plus at most one, with the player as its causing entity.
    pub(super) fn dragon_thorns(&mut self, attacker: u32, min: f32, max: f32) {
        let Some(d) = self.dragon.get_mut(attacker) else {
            return;
        };
        let damage = d.random.next_float() * (max - min) + min;
        let by = Some(self.acting_player());
        self.with_dragon(attacker, |game| {
            game.hurt_dragon(2, damage, by, DamageKind::Thorns)
        });
    }
    /// Damage from the dragon, which is its causing entity
    /// (`DamageSources.mobAttack(dragon)`, `indirectMagic(cloud, dragon)`): the
    /// death message names it, or the cloud once the dragon is gone. A cloud
    /// without its dragon (`AreaEffectCloud.getOwner` is null) hurts the same on
    /// every difficulty.
    fn dragon_hurts_player(&mut self, damage_type: &str, amount: f32) {
        let dragon = self.dragon.as_ref().map(|d| d.id);
        self.note_dragon_attacker(damage_type);
        self.dragon_hits_player(damage_type, amount);
        // EnderDragon.hurt(List) runs effects even when hurtServer refused.
        // The breath cloud's indirect magic never runs them.
        if damage_type == "minecraft:mob_attack"
            && let Some(id) = dragon
        {
            self.thorns(id);
        }
    }
    /// `LivingEntity.hurtServer` of the player in place by the active dragon: the
    /// shield, the damage, then `dealDefaultKnockback`, away from the dragon or from
    /// the breath cloud at the running attack's position.
    fn dragon_hits_player(&mut self, damage_type: &str, amount: f32) {
        let dragon = self.dragon.as_ref().map(|d| (d.id, d.position));
        let causing = dragon.map_or(0, |(id, _)| id as i32);
        let contact = damage_type == "minecraft:mob_attack";
        let mut attack = self.current_attack();
        attack.attacker = causing;
        if contact {
            attack.position = dragon.map(|(_, at)| [at.x, at.y, at.z]);
        }
        let from = attack.position;
        let Some(id) = self.health_resources.damage.id(damage_type) else {
            return;
        };
        let blocking = self.player_blocking(from, damage_type, false);
        let before = self
            .player
            .as_mut()
            .map(|p| (p.velocity, std::mem::take(&mut p.health.sync_velocity)));
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let outcome = self
            .hurt_player_equipment(
                id,
                amount,
                blocking,
                dragon.is_some(),
                causing,
                false,
                &attack,
                None,
            )
            .unwrap_or_default();
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), Some(id)));
        self.combat.finish_hit(damage_type, recorded);
        let source = HurtSource {
            damage_type,
            causing,
            direct: if contact { causing } else { 0 },
            position: from,
        };
        // `blockUsingItem` asks for a living direct entity, which a cloud isn't.
        let attacker = dragon.map(|(id, _)| id);
        self.after_block(outcome, (attacker, !contact), source, &attack);
        if outcome.knockback
            && let Some(p) = self.player.as_mut()
        {
            let (xd, zd) = from.map_or((0.0, 0.0), |from| {
                (from[0] - p.position.x, from[2] - p.position.z)
            });
            if outcome.blocked <= 0.0 {
                p.health.indicate_damage(xd, zd, self.yaw);
            }
            self.knock_back_player(f64::from(0.4_f32), xd, zd, source, &attack, amount);
        }
        // `blockedByItem` pulls the player even when the cooldown then refuses the hit, but
        // without `markHurt` their client, which moves them, is not told.
        if let Some((velocity, marked)) = before
            && let Some(p) = self.player.as_mut()
        {
            if !p.health.sync_velocity {
                p.velocity = velocity;
            }
            p.health.sync_velocity |= marked;
        }
    }
    /// The causing entity of the dragon's next `damage_type` damage, for the
    /// death message.
    fn note_dragon_attacker(&mut self, damage_type: &str) {
        if let Some(id) = self.dragon.as_ref().map(|d| d.id) {
            let name = Text::translate("entity.minecraft.ender_dragon", &[]);
            self.note_named_attacker(damage_type, id, name);
        } else if damage_type == "minecraft:indirect_magic" {
            let name = Text::translate("entity.minecraft.area_effect_cloud", &[]);
            self.note_direct_entity(damage_type, name);
        }
    }
}

impl Game<'_> {
    /// `FireworkRocketEntity.dealExplosionDamage` on the dragon acted on: a living
    /// entity in the rocket's `inflate(5)` box and within 5 blocks, seen at its
    /// feet or middle, takes `EnderDragon.hurtServer` (`hurt(body, ...)`).
    pub(super) fn rocket_blast_dragon(
        &mut self,
        from: Vec3,
        damage: f32,
        reach: Aabb,
        by: Option<FightWho>,
    ) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let p = d.position;
        let d2 = (p.x - from.x).powi(2) + (p.y - from.y).powi(2) + (p.z - from.z).powi(2);
        if d2 > 25.0 || !d.whole_box().intersects(reach) {
            return;
        }
        let world = self.mob_world_base(&[]);
        let sees = (0..2).any(|step| {
            let to = Vec3::new(p.x, p.y + 8.0 * 0.5 * f64::from(step), p.z);
            world.clear_between(from, to, false)
        });
        if !sees {
            return;
        }
        let amount = super::fireworks::blast_damage(damage, from, p);
        let kind = DamageKind::Fireworks;
        let source = hurt_source(kind, by.map(|who| self.fight_entity(who)), None);
        self.hurt_dragon_part_at(
            BODY,
            amount,
            by,
            kind,
            DragonHitOrigin {
                source,
                from: Some(from),
                through_part: false,
            },
        );
    }
    /// `ServerExplosion.hurtEntities`: pass the blast's actual damage type to
    /// the crystals and dragons that `explosion_detonate` did not spare.
    pub(super) fn explosion_hits_special(
        &mut self,
        center: [f64; 3],
        radius: f32,
        blocks: &[[i32; 3]],
        damage_type: &str,
    ) {
        if self.crystals.is_empty() && self.dragon.is_none() {
            return;
        }
        let diameter = f64::from(radius * 2.0);
        let in_reach = |p: Vec3| {
            ((p.x - center[0]).powi(2) + (p.y - center[1]).powi(2) + (p.z - center[2]).powi(2))
                .sqrt()
                / diameter
                <= 1.0
        };
        let crystals: Vec<Vec3> = self
            .crystals
            .iter()
            .filter(|c| in_reach(c.position) && self.combat.visits(c.id))
            .map(|c| c.position)
            .collect();
        // The blast's source carries the player who set it off, if any.
        let by = self.command_player(self.explosion_kill_credit());
        let tags = DamageTags::of(&self.health_resources.damage, damage_type);
        let kind = self.dragon_damage_kind(damage_type, self.blast_damage_kind(), by);
        for at in crystals {
            // Look up the current index after each removal.
            if let Some(i) = self.crystals.iter().position(|c| c.position == at) {
                let id = self.crystals[i].id;
                let causing = self.blast_attacker().map_or(0, |(id, _)| id as i32);
                let vanilla = tags.crystal_immune(
                    self.crystals[i].invulnerable,
                    self.creative_damage_source_id(causing),
                );
                let source = HurtSource {
                    damage_type,
                    causing,
                    direct: self
                        .combat
                        .explosion_direct
                        .or(self.combat.explosion_source)
                        .map_or(0, |id| id as i32),
                    position: Some(center),
                };
                if self.native_nonliving_invulnerable(id, "minecraft:end_crystal", source, vanilla)
                {
                    continue;
                }
                self.crystals[i].invulnerable = false;
                self.destroy_crystal(i, by, tags.crystal_damage);
            }
        }
        self.each_dragon(None, |game, id| {
            if game.combat.visits(id)
                && let Some(kind) = kind
            {
                game.explosion_hits_dragon(center, radius, blocks, by, kind);
            }
        });
    }
    /// `ServerExplosion.hurtEntities` on one dragon: each part's damage, then the blast's push.
    fn explosion_hits_dragon(
        &mut self,
        center: [f64; 3],
        radius: f32,
        blocks: &[[i32; 3]],
        by: Option<FightWho>,
        kind: DamageKind,
    ) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let hits = d.explosion_hits(center, radius, |b| {
            let (lo, hi) = (b.min_position(), b.max_position());
            self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
        });
        let whole = d.whole_box();
        let (lo, hi) = (whole.min_position(), whole.max_position());
        let exposure = self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        let source = hurt_source(kind, by.map(|who| self.fight_entity(who)), None);
        let from = Some(Vec3::new(center[0], center[1], center[2]));
        for (part, amount) in hits {
            self.hurt_dragon_part_at(
                part,
                amount,
                by,
                kind,
                DragonHitOrigin {
                    source,
                    from,
                    through_part: true,
                },
            );
        }
        let Some((id, mut push)) = self
            .dragon
            .as_ref()
            .and_then(|d| Some((d.id, d.explosion_knockback(center, radius, exposure)?)))
        else {
            return;
        };
        self.native_explosion_knockback(self.dim.id(), center, blocks, Some(id), &mut push);
        // The dragon is stored apart from the mobs, so the blast walk's
        // `push_from_explosion` never reaches it: the same finite gate here,
        // applied whole or not at all.
        if let Some(d) = self.dragon.as_mut()
            && let Some(summed) =
                finite_velocity_add(d.velocity, Vec3::new(push[0], push[1], push[2]))
        {
            d.velocity = summed;
        }
    }
}
