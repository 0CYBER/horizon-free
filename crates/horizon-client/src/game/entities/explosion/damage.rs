/// `ServerExplosion.hurtEntities`: an entity is hurt when its position is
/// within the blast's diameter of the centre.
pub(super) fn blast_reaches(center: [f64; 3], diameter: f64, at: [f64; 3]) -> bool {
    let d =
        ((at[0] - center[0]).powi(2) + (at[1] - center[1]).powi(2) + (at[2] - center[2]).powi(2))
            .sqrt();
    d / diameter <= 1.0
}

/// `ItemEntity.ignoreExplosion` through
/// `ServerExplosion.shouldAffectBlocklikeEntities`: an explosion that does not
/// affect blocklike entities is ignored entirely by a dropped item. With
/// `mobGriefing` off (`canEntityGrief` for the exploding entity) that is every
/// blast that keeps blocks; with it on, none (no wind charge goes through
/// `server_explode`).
fn items_ignore_explosion(mob_griefing: bool, interaction: BlockInteraction) -> bool {
    !mob_griefing && !interaction.affects_blocklike()
}

/// Whether a blast leaves item frames, paintings, cushions and armour stands
/// alone. Without `mobGriefing` (`canEntityGrief` for the exploding entity), a
/// blast that keeps blocks is ignored (`ServerExplosion.shouldAffectBlocklikeEntities`
/// through their `ignoreExplosion`; no wind charge goes through `server_explode`).
/// `mob_refused`: a mob causes the blast and may not grief, so it does no harm
/// (`BlockAttachedEntity.hurtServer` and `ArmorStand.hurtServer`:
/// `source.getEntity() instanceof Mob`, with `canEntityGrief` for that mob).
pub(super) fn blast_spares_decorations(
    mob_griefing: bool,
    interaction: BlockInteraction,
    mob_refused: bool,
    source_in_water: bool,
) -> bool {
    // `BlockAttachedEntity.ignoreExplosion`: a source in water first.
    source_in_water || mob_refused || (!mob_griefing && !interaction.affects_blocklike())
}

/// The largest squared distance from a blast's centre that is still within `diameter`: for `d2` above it, and
/// for no other, `d2.sqrt() / diameter > 1.0`, so a walk over thousands of entities spares the root and the
/// division.
fn squared_reach(diameter: f64) -> f64 {
    let mut reach = diameter * diameter;
    while reach < f64::INFINITY && reach.next_up().sqrt() <= diameter {
        reach = reach.next_up();
    }
    reach
}

/// How far the blast's `center` is from `p`.
fn blast_distance(center: [f64; 3], p: [f64; 3]) -> f64 {
    squared_distance(center, p).sqrt()
}

fn squared_distance(center: [f64; 3], p: [f64; 3]) -> f64 {
    (p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2) + (p[2] - center[2]).powi(2)
}

/// The unit vector from `center` to `origin`, 0 when they coincide.
fn blast_direction(center: [f64; 3], origin: [f64; 3]) -> [f64; 3] {
    let d = [
        origin[0] - center[0],
        origin[1] - center[1],
        origin[2] - center[2],
    ];
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if l < 1.0e-4 {
        [0.0; 3]
    } else {
        [d[0] / l, d[1] / l, d[2] / l]
    }
}

/// The blast as `native_explosion_knockback` tells it: its centre and the
/// blocks it is about to break.
struct ExplosionHookContext<'a> {
    center: [f64; 3],
    blocks: &'a [[i32; 3]],
    explicit_cause: Option<Option<ExplosionCause>>,
    direct_name: Option<Text>,
    held_item: Option<Text>,
    credit: bool,
    /// The calculator's `shouldDamageEntity`, and its knockback multiplier for
    /// a player that isn't flying and for one that is.
    hurts: bool,
    knockback: f32,
    flying_knockback: f32,
}

/// An entity in the blast's reach: how far (as a share of the blast's
/// diameter), how much of it the rays see, and the knockback.
struct Hit {
    dist: f64,
    exposure: f32,
    push: Vec3,
}

/// Apply blast damage when the mob's team and wither immunity allow it.
fn hurt_mob(
    level: &mut DamageLevel<'_>,
    m: &mut horizon_client::mobs::Mob,
    hurtable: bool,
    cause: Option<horizon_client::mobs::Species>,
    (amount, mut source): (f32, horizon_client::mobs::Damage),
) -> bool {
    source.attacker_species = cause;
    hurtable && m.damage(level, amount, source)
}

/// A blast's causing entity and its name (`Explosion.getIndirectSourceEntity`):
/// the mob that owns the exploding projectile while it is in the level
/// (`Projectile.getOwner` is null once it is removed), else the exploding
/// mob. `live` names a mob in the level, `exploded` the mobs whose blast
/// went off this tick and that already left it.
fn blast_cause(
    owner: Option<u32>,
    exploding: Option<u32>,
    live: impl Fn(u32) -> Option<Text>,
    exploded: &[(u32, Text)],
) -> Option<(u32, Text)> {
    if let Some(owner) = owner {
        return live(owner).map(|name| (owner, name));
    }
    let id = exploding?;
    let name = live(id).or_else(|| {
        exploded
            .iter()
            .rfind(|(m, _)| *m == id)
            .map(|(_, n)| n.clone())
    })?;
    Some((id, name))
}

impl Game<'_> {
    pub(super) fn explosion_entity_name(&self, id: u32, kind: &str) -> Text {
        self.persist_raw(id)
            .and_then(|r| r.get("CustomName"))
            .map_or_else(
                || Text::translate(&format!("entity.{}", kind.replace(':', ".")), &[]),
                |name| {
                    horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(
                        name,
                    ))
                },
            )
    }

    fn explosion_cause_resolves(&self, cause: &ExplosionCause) -> bool {
        if !cause.player {
            return self
                .mobs
                .iter()
                .any(|m| m.id == cause.entity.0 && !m.removed);
        }
        let acting = self
            .lan_acting_entity
            .or_else(|| self.player.as_ref().map(|p| p.entity_id as u32));
        acting == Some(cause.entity.0)
            || self.lan.as_ref().is_some_and(|host| {
                host.hub
                    .guests
                    .iter()
                    .any(|g| g.entity_id as u32 == cause.entity.0)
            })
    }

    /// An explicit DamageSource must not inherit an enclosing blast's cause.
    pub(super) fn with_explosion_cause<R>(
        &mut self,
        cause: Option<ExplosionCause>,
        direct_source: (u32, Text),
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        // The DamageSource retains the removed mob's display name. This is
        // deliberately not added to exploded_kinds: its EntityReference no
        // longer resolves for kill credit, unlike Horizon's early exploders.
        if let Some(cause) = &cause
            && cause.species.is_some()
            && !self.mobs.iter().any(|m| m.id == cause.entity.0)
            && !self
                .combat
                .exploded
                .iter()
                .any(|(id, _)| *id == cause.entity.0)
        {
            self.combat.exploded.push(cause.entity.clone());
        }
        let source = self.combat.explosion_source.take();
        let owner = self.combat.explosion_owner.take();
        let player = self.combat.blast_owner.take();
        let guest = self.combat.blast_guest.take();
        let direct = self.combat.explosion_cause.take();
        self.combat.explosion_source = Some(direct_source.0);
        let outer_direct = self
            .combat
            .explicit_explosion_direct
            .replace(direct_source.1);
        if let Some(cause) = &cause {
            if cause.player {
                self.combat.blast_owner = Some(cause.entity.clone());
                self.combat.blast_guest = cause.guest;
            } else {
                self.combat.explosion_owner = Some(cause.entity.0);
            }
        }
        let outer = self.combat.explicit_explosion_cause.replace(cause);
        let result = run(self);
        self.combat.explicit_explosion_cause = outer;
        self.combat.explosion_source = source;
        self.combat.explosion_owner = owner;
        self.combat.blast_owner = player;
        self.combat.blast_guest = guest;
        self.combat.explosion_cause = direct;
        self.combat.explicit_explosion_direct = outer_direct;
        result
    }

    /// The blast damage's cause. An explicit crystal/cart DamageSource may
    /// differ from the explosion's own indirect source.
    pub(super) fn blast_attacker(&self) -> Option<(u32, Text)> {
        if let Some(cause) = &self.combat.explicit_explosion_cause {
            return cause.as_ref().map(|c| {
                let name = (!c.player)
                    .then(|| self.mob_display_name(c.entity.0))
                    .flatten()
                    .unwrap_or_else(|| c.entity.1.clone());
                (c.entity.0, name)
            });
        }
        // `Explosion.getIndirectSourceEntity`: a primed TNT's owner names the
        // blast before any mob does, which makes the damage type
        // `minecraft:player_explosion` (`server_explode` asks this).
        self.combat.blast_owner.clone().or_else(|| {
            blast_cause(
                self.combat.explosion_owner,
                self.combat.explosion_source,
                |id| self.mob_display_name(id),
                &self.combat.exploded,
            )
        })
    }
    /// `Explosion.getIndirectSourceEntity` as the kind that caused it: a
    /// primed TNT's owner, the mob whose blast it is, or a projectile's owner.
    /// An explicit crystal or cart cause has no indirect source (`Explosion`'s
    /// switch).
    fn blast_indirect_source(&self) -> Option<Who> {
        if self.combat.explicit_explosion_cause.is_some() {
            return None;
        }
        if let Some((id, _)) = &self.combat.blast_owner {
            if self.combat.blast_owner_player {
                return Some(Who::Player);
            }
            // `PrimedTnt.getOwner` is an `EntityReference`: a removed owner
            // does not resolve, though the TNT still saves its UUID.
            return self
                .mobs
                .iter()
                .any(|m| m.id == *id && !m.removed)
                .then_some(Who::Mob(*id));
        }
        if let Some(id) = self.combat.explosion_owner {
            return self
                .mobs
                .iter()
                .any(|m| m.id == id && !m.removed)
                .then_some(Who::Mob(id));
        }
        // The exploding mob itself: `Explosion.getIndirectSourceEntity` names
        // it directly, even after its own tick marked it removed.
        self.combat.explosion_source.map(Who::Mob)
    }
    /// `damageSource.getEntity()` for a redirectable projectile in this
    /// blast (`ServerExplosion.hurtEntities`): `DamageSource.getEntity()`
    /// is the *causing* entity, which the walk already resolves as the
    /// blast's kill credit (`explosion_kill_credit`): an explicit
    /// crystal/cart cause, a primed TNT's owner, a projectile's living
    /// owner, the exploding mob itself, or none. Resolved here to a
    /// projectile's owner fields (who, UUID, guest); the causing entity
    /// is living, a projectile, or null, never a vehicle. A causing mob that is
    /// not (or no longer) in the level — the creeper its own blast
    /// removed, a dragon or stand a native blast names — keeps only its
    /// UUID, as an unresolved `EntityReference` does. No causing entity
    /// (an unowned TNT, an ownerless crystal/cart source, a bed's blast)
    /// clears the owner, as `EntityReference.of(null)` does.
    fn blast_damage_owner(
        &mut self,
        credit: Option<super::commands::Target>,
    ) -> (Option<Who>, Option<[i32; 4]>, Option<u32>) {
        use super::commands::Target;
        match credit {
            None => (None, None, None),
            Some(Target::Player) => (Some(Who::Player), self.player_uuid_of(None), None),
            Some(Target::Guest(conn)) => (
                Some(Who::Player),
                self.player_uuid_of(Some(conn)),
                Some(conn),
            ),
            Some(Target::Mob(id)) => {
                if self.mobs.iter().any(|m| m.id == id && !m.removed) {
                    (Some(Who::Mob(id)), Some(self.uuid_for(id)), None)
                } else {
                    let uuid = self
                        .persist
                        .uuids
                        .get(&id)
                        .copied()
                        .or_else(|| Some(self.uuid_for(id)));
                    (None, uuid, None)
                }
            }
            Some(Target::Projectile(id)) => {
                // An ownerless arrow as the causing entity is no living
                // owner, but its reference resolves by UUID as a gone
                // mob's does.
                let uuid = self
                    .persist
                    .uuids
                    .get(&id)
                    .copied()
                    .or_else(|| Some(self.uuid_for(id)));
                (None, uuid, None)
            }
            Some(_) => (None, None, None),
        }
    }

    /// `Projectile.setOwner(damageSource.getEntity())` for the projectile
    /// at `i` when its type is in `#minecraft:redirectable_projectile` (a
    /// ghast's fireball and both wind charges): it is the blast's causing
    /// entity's now, for the damage credit and the deflection checks that
    /// read `owner` from here on. Anything else keeps its owner.
    fn blast_set_projectile_owner(
        &mut self,
        i: usize,
        fields: &(Option<Who>, Option<[i32; 4]>, Option<u32>),
    ) {
        let redirectable = self.is_redirectable_type(self.creatures.projectiles[i].entity_type());
        self.creatures.projectiles.update(i, |p| {
            if redirectable {
                (p.owner, p.owner_uuid, p.guest) = *fields;
                p.owner_vehicle = None;
            }
        });
    }

    /// The `setOwner` half of `hurtEntities` for a projectile the blast
    /// does not push: a wind charge's `push` is empty in vanilla, yet the
    /// owner still changes when the blast does not ignore it and it stands
    /// within the diameter. Its motion stays as it was.
    fn blast_redirect_projectile(
        &mut self,
        handle: EntityHandle,
        center: [f64; 3],
        diameter: f64,
        blast: &Blast,
        fields: &(Option<Who>, Option<[i32; 4]>, Option<u32>),
    ) {
        let EntityHandle::Projectile(i) = handle else {
            return;
        };
        if with_entity!(self, handle, e => e.ignores_explosion(blast)) {
            return;
        }
        let redirectable = self.is_redirectable_type(self.creatures.projectiles[i].entity_type());
        self.creatures.projectiles.update(i, |p| {
            if !redirectable {
                return;
            }
            let feet = p.position;
            if blast_distance(center, [feet.x, feet.y, feet.z]) / diameter > 1.0 {
                return;
            }
            (p.owner, p.owner_uuid, p.guest) = *fields;
            p.owner_vehicle = None;
        });
    }

    /// `ServerExplosion.hurtEntities` for the player: damage scaled by
    /// distance and exposure, through a raised shield (`hurtServer` blocks
    /// explosions like any attack from where the blast is), then the push
    /// (less with explosion knockback resistance; none for spectators or a
    /// creative player flying).
    ///
    /// Returns the push their client adds from the explosion packet
    /// (`hitPlayers`), unless a hurt marked their velocity: that goes to them
    /// whole, this push in it, once their server copy has travelled
    /// (Entity.markHurt, then ServerEntity.sendChanges), and replaces what the
    /// packet would add.
    ///
    /// `cause` is the blast's source as predicates see it, read before the
    /// guests' turns swap their own combat state in.
    fn explosion_hurt_player(
        &mut self,
        context: &ExplosionHookContext<'_>,
        radius: f32,
        damage_type: &str,
        exploding: Option<u32>,
        attacker: Option<&(u32, Text)>,
        cause: Option<&horizon_client::advancements::EntityView>,
    ) -> Option<[f64; 3]> {
        let ExplosionHookContext { center, blocks, .. } = *context;
        let flying = self.player.as_ref().is_some_and(|p| p.flying);
        let knockback = if flying {
            context.flying_knockback
        } else {
            context.knockback
        };
        let diameter = f64::from(radius * 2.0);
        // Blast protection: `EXPLOSION_KNOCKBACK_RESISTANCE` (0.15 per level and
        // piece, so two Blast Protection IV pieces cancel it).
        let resistance = self
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:explosion_knockback_resistance").ok())
            .unwrap_or(0.0);
        let p = self.player.as_ref()?;
        let feet = [p.position.x, p.position.y, p.position.z];
        let dist = ((feet[0] - center[0]).powi(2)
            + (feet[1] - center[1]).powi(2)
            + (feet[2] - center[2]).powi(2))
        .sqrt()
            / diameter;
        if dist > 1.0 {
            return None;
        }
        // `getEntities(this.source, ...)`: a player that is the blast's source is spared.
        let acting = self.lan_acting_entity.or(Some(p.entity_id as u32));
        if self.combat.explosion_source_named && exploding == acting {
            return None;
        }
        // ServerPlayer.onExplosionHit: the blast that hit the player is theirs.
        self.adv.marks.blast = Some((feet, cause.cloned()));
        let w = f64::from(p.dimensions.width) / 2.0;
        let h = f64::from(p.dimensions.height);
        let eye = [
            feet[0],
            feet[1] + f64::from(p.dimensions.eye_height),
            feet[2],
        ];
        // Neither hurt nor pushed: not checked for exposure.
        let exposure = if context.hurts || knockback != 0.0 {
            self.seen_percent(
                center,
                [feet[0] - w, feet[1], feet[2] - w],
                [feet[0] + w, feet[1] + h, feet[2] + w],
            )
        } else {
            0.0
        };
        let pow = (1.0 - dist) * f64::from(exposure);
        let amount = ((pow * pow + pow) / 2.0 * 7.0 * diameter + 1.0) as f32;
        let d = [eye[0] - center[0], eye[1] - center[1], eye[2] - center[2]];
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let dir = if l < 1.0e-4 {
            [0.0; 3]
        } else {
            [d[0] / l, d[1] / l, d[2] / l]
        };
        let power = pow * f64::from(knockback) * (1.0 - resistance);
        // `shouldDamageEntity`, then `source.doTeamsAllowDamage(entity)`.
        let hurtable = context.hurts
            && exploding.is_none_or(|id| {
                horizon_client::scoreboard::teams_allow_damage(
                    self.mob_team(id),
                    self.player_team(),
                )
            });
        let blocking = self
            .player_blocking(Some(center), damage_type, false)
            .filter(|_| context.hurts);
        let raised = blocking.is_some();
        let (creative, spectator) = (self.creative, self.spectator());
        let mut outcome = horizon_client::health::BlockOutcome::default();
        let mut pushed = None;
        let explicit = context.explicit_cause.as_ref().and_then(|c| c.as_ref());
        let living_attacker = explicit.is_none_or(|c| c.player || c.species.is_some());
        let living_non_player = context
            .explicit_cause
            .as_ref()
            .map_or(attacker.is_some(), |c| {
                c.as_ref().is_some_and(|c| !c.player && c.species.is_some())
            });
        // The death message names the blast's causing entity. It goes to this
        // player's tracker, the host's or a guest's.
        if let Some((id, name)) = attacker.filter(|_| !creative && !spectator && hurtable) {
            if living_attacker && context.credit {
                self.note_player_attacker(
                    damage_type,
                    *id,
                    name.clone(),
                    context.held_item.clone(),
                );
            } else {
                self.note_uncredited_attacker(
                    damage_type,
                    *id,
                    name.clone(),
                    context.held_item.clone(),
                    living_attacker,
                );
            }
        } else if !creative
            && !spectator
            && hurtable
            && let Some(direct) = context.direct_name.clone()
        {
            self.note_direct_entity(damage_type, direct);
        }
        let rules = self.world.health_rules;
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let source_id = self.health_resources.damage.id(damage_type);
        if let Some(p) = self.player.as_mut()
            && let Some(id) = source_id
        {
            // Creative damage is attempted and refused by Player.hurtServer, not here.
            if !spectator
                && hurtable
                && let Ok(o) = p.hurt_caused_by(
                    crate::game::entity::damage_level_of!(self, scoped on player),
                    &self.motion.health,
                    rules,
                    id,
                    amount,
                    blocking,
                    living_non_player,
                    // The blast's causing entity.
                    attacker.map_or(0, |(id, _)| *id as i32),
                    false,
                )
            {
                outcome = o;
                // dealDefaultKnockback's `indicateDamage` points at the blast
                // (the source position), not the no-direction fallback.
                if o.knockback && o.blocked <= 0.0 {
                    p.health
                        .indicate_damage(center[0] - feet[0], center[2] - feet[2], p.yaw);
                }
            }
        }
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), source_id));
        self.combat.finish_hit(damage_type, recorded);
        // The blast's `hurtServer` attempt reached `removeEntitiesOnShoulder`
        // (offset 48) before any refusal, peaceful scaling included.
        if outcome.shoulders_to_remove {
            self.remove_entities_on_shoulder();
            // Already respawned inside the hit: clear the body's record of
            // the same step (see `hurt_player_equipment`).
            if let Some(p) = self.player.as_mut() {
                p.shoulder_removal_pending = false;
            }
        }
        // Up before the push: getting up stops the player where they stand.
        self.wake_hurt_sleeper();
        // `Player.isPushedByExplosions`: a passenger isn't, its vehicle is.
        if !spectator && self.riding.is_none() {
            let mut push = [dir[0] * power, dir[1] * power, dir[2] * power];
            self.native_explosion_knockback(self.dim.id(), center, blocks, None, &mut push);
            if let Some(p) = self.player.as_mut() {
                // A rejected (non-finite) push leaves the velocity standing
                // and is not reported: no packet knockback for a push that
                // never applied. The hurt above still stands.
                if let Some(summed) =
                    finite_velocity_add(p.velocity, Vec3::new(push[0], push[1], push[2]))
                {
                    p.velocity = summed;
                    if !(creative && flying) {
                        // ServerExplosion.hitPlayers: the packet carries the push even when the hurt
                        // also marks the velocity (its motion packet follows).
                        pushed = Some(push);
                    }
                }
            }
        }
        if raised {
            let source = mod_api::entity::health::HurtSource {
                damage_type,
                causing: attacker.map_or(0, |(id, _)| *id as i32),
                direct: 0,
                position: None,
            };
            let attack = self.current_attack();
            self.after_block(outcome, (None, false), source, &attack);
        }
        pushed
    }

    /// Where a blast at `center` reaches `entity`, unless it ignores the blast
    /// or is out of range (`getEntities` and `ServerExplosion.hurtEntities`).
    /// Generic over the kind, so every walked list gets its own copy.
    fn blast_hit<E: Entity>(
        &self,
        entity: &E,
        center: [f64; 3],
        diameter: f64,
        blast: &Blast,
        seen: bool,
    ) -> Option<Hit> {
        if entity.ignores_explosion(blast) || !entity.pushed_by_explosion() {
            return None;
        }
        let feet = entity.position();
        let dist = blast_distance(center, [feet.x, feet.y, feet.z]) / diameter;
        if dist > 1.0 {
            return None;
        }
        let b = entity.explosion_box();
        let (lo, hi) = (b.min_position(), b.max_position());
        let exposure = if seen {
            self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
        } else {
            0.0
        };
        let dir = blast_direction(
            center,
            [feet.x, feet.y + entity.explosion_eye_height(), feet.z],
        );
        // `(1.0 - knockbackResistance)`: a living entity's
        // `EXPLOSION_KNOCKBACK_RESISTANCE` (Blast Protection) takes its share
        // off the push; the calculator's multiplier comes on top in the walk.
        // Read where the walk reaches it, as the gear was before its hurt.
        let mut power = (1.0 - dist) * f64::from(exposure);
        if power != 0.0 {
            power *= 1.0 - entity.explosion_knockback_resistance(&self.attribute_reads());
        }
        Some(Hit {
            dist,
            exposure,
            push: Vec3::new(dir[0] * power, dir[1] * power, dir[2] * power),
        })
    }
    /// `ServerExplosion.hurtEntities` (player, mobs, items, primed TNT, minecarts);
    /// the player takes `damage_type`. Returns the pushes the players' clients add
    /// themselves: their own (`explosion_hurt_player`) and the vehicle's they drive.
    fn explosion_hurt_entities(
        &mut self,
        center: [f64; 3],
        radius: f32,
        damage_type: &str,
        interaction: BlockInteraction,
        blocks: &[[i32; 3]],
        entity: Option<(u32, &'static str)>,
    ) -> Vec<ExplosionPush> {
        if radius < 1.0e-5 {
            return Vec::new();
        }
        // The calculator's answers, read before the guests' turns swap their
        // own combat state in.
        let hurts = self.blast_damages_entities();
        let (knockback, flying_knockback) =
            (self.blast_knockback(false), self.blast_knockback(true));
        let kind = self.blast_damage_kind();
        if hurts {
            self.explosion_hits_special(center, radius, blocks, damage_type);
        }
        let diameter = f64::from(radius * 2.0);
        let damage = |dist: f64, exposure: f32| {
            let pow = (1.0 - dist) * f64::from(exposure);
            ((pow * pow + pow) / 2.0 * 7.0 * diameter + 1.0) as f32
        };
        // `source.doTeamsAllowDamage(entity)`: the exploding mob spares its
        // team mates when its team has no friendly fire (they are still pushed).
        let exploding = self.combat.explosion_source;
        let teams_allow = |g: &Self, victim: Option<&horizon_client::scoreboard::Team>| {
            exploding.is_none_or(|id| {
                horizon_client::scoreboard::teams_allow_damage(g.mob_team(id), victim)
            })
        };
        // The player, then every other player in the level (LAN guests),
        // each swapped in as the player. In a guest's turn (their hit on an
        // end crystal) the player is that guest. The blast's source is the
        // same for all of them (`onExplosionHit(this.source)`).
        let attacker = self.blast_attacker();
        let blast_source = self.combat.explosion_cause.clone();
        let context = ExplosionHookContext {
            center,
            blocks,
            explicit_cause: self.combat.explicit_explosion_cause.clone(),
            direct_name: self.combat.explicit_explosion_direct.clone(),
            credit: self
                .combat
                .explicit_explosion_cause
                .as_ref()
                .is_none_or(|cause| {
                    cause
                        .as_ref()
                        .is_some_and(|cause| self.explosion_cause_resolves(cause))
                }),
            held_item: self
                .combat
                .explicit_explosion_cause
                .as_ref()
                .and_then(|c| c.as_ref())
                .and_then(|c| {
                    if c.player {
                        self.player_main_hand_custom_name(c.guest)
                    } else {
                        self.mob_main_hand_name(c.entity.0)
                    }
                }),
            hurts,
            knockback,
            flying_knockback,
        };
        // Captured before the player hurts: a parrot released from a
        // shoulder inside a hurt is a new entity and must not be hit by
        // this same blast (vanilla gathers the affected list first).
        let mut cursor = self.entity_id_cursor();
        // Only the default walk uses storage order. A listener may supply
        // an arbitrary list of its own, including edits and repeats.
        if self.combat.blast_hit_list.is_none() {
            cursor.narrow_tnt(&self.tnts, center, diameter);
        }
        let own = if self
            .lan_acting_entity
            .is_some_and(|id| !self.combat.visits(id))
        {
            None
        } else {
            self.explosion_hurt_player(
                &context,
                radius,
                damage_type,
                exploding,
                attacker.as_ref(),
                blast_source.as_ref(),
            )
        };
        let pushes_player = |(conn, push)| ExplosionPush {
            conn,
            vehicle: None,
            push,
        };
        let own = self.lan_acting.zip(own).map(pushes_player);
        let mut pushed: Vec<_> = own.into_iter().collect();
        if let Some(host) = self.lan.as_ref() {
            let combat = &self.combat;
            let guests: Vec<u32> = host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g))
                .filter(|g| u32::try_from(g.entity_id).map_or(true, |id| combat.visits(id)))
                .map(|g| g.conn)
                .collect();
            let attack = self.attack_made_by(attacker.as_ref().map_or(0, |(id, _)| *id as i32));
            for conn in guests {
                let push = self.as_guest(conn, |g| {
                    g.with_attack(attack.clone(), |g| {
                        g.explosion_hurt_player(
                            &context,
                            radius,
                            damage_type,
                            exploding,
                            attacker.as_ref(),
                            blast_source.as_ref(),
                        )
                    })
                });
                if let Some(Some(push)) = push {
                    pushed.push(pushes_player((conn, push)));
                }
            }
        }
        // Mobs. `WitherBoss.hurtServer`: a wither shrugs off an undead cause.
        let cause = self
            .combat
            .explicit_explosion_cause
            .as_ref()
            .and_then(|c| c.as_ref())
            .and_then(|c| c.species)
            .or_else(|| {
                self.combat
                    .explosion_owner
                    .or(exploding)
                    .and_then(|id| self.mobs.iter().find(|m| m.id == id))
                    .map(|m| m.species())
            });
        // `ServerExplosion.hurtEntities`: every entity in reach, on the walk. Each
        // answers `ignoreExplosion` itself (`Entity::ignores_explosion`); the rest
        // is the same for all, and only what a blast does to a kind differs. The
        // walk covers the entities there are now: what the blast drops or spawns
        // is not hit by it. Destroyed items and orbs are squeezed out afterwards
        // (as `retain` does), and a destroyed boat or cart shifts its list, so
        // `gone` counts how far.
        let blast = Blast {
            vehicles_ignore: matches!(self.blast_indirect_source(), Some(Who::Mob(_)))
                && !self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            items_ignore: items_ignore_explosion(self.blast_griefs(), interaction),
            spared: exploding.filter(|_| self.combat.explosion_source_named),
        };
        // `VehicleEntity.hurtServer` credits its ENTITY_DAMAGE to
        // `DamageSource.getEntity`, which for a blast is its indirect source.
        let blast_by = self.explosion_kill_credit();
        // `ServerExplosion.hurtEntities`: a redirectable projectile the
        // blast pushes becomes `damageSource.getEntity()`'s (the causing
        // entity `blast_by` names), read once for the walk as the
        // DamageSource was made.
        let damage_owner = self.blast_damage_owner(blast_by);
        // DamageSources.explosion(direct, causing): a fresh source for the
        // whole walk, never the outer attack that happened to start it.
        let direct = entity
            .map(|(id, _)| id)
            .or(self.combat.explosion_direct)
            .or(exploding);
        let mut attack =
            self.entity_attack(blast_by, direct.and_then(|id| self.level_entity(id as i32)));
        // The guest may be in the acting player's slot, where looking up
        // the owner of the world by entity id does not identify the guest.
        attack.player_uuid = match damage_owner.0 {
            Some(Who::Player) => damage_owner.1,
            _ => None,
        };
        // A ticking projectile or a just-removed exploder may no longer
        // be in the resident list. Its source still names that entity.
        if let Some(id) = direct {
            attack.direct = Some(id as i32);
            if self.combat.attack().projectile == attack.direct {
                attack.projectile = attack.direct;
                attack.projectile_is_large_fireball =
                    self.combat.attack().projectile_is_large_fireball;
            }
        }
        let mut destroyed_contents = Vec::new();
        let provenance = self.lan.as_ref().is_some_and(|lan| lan.hub.provenance_on());
        let mut gone = Vec::new();
        macro_rules! blocked_damage {
            ($id:expr, $kind:expr) => {{
                let source = horizon_client::health::HurtSource {
                    damage_type,
                    causing: attacker.as_ref().map_or(0, |(id, _)| *id as i32),
                    direct: exploding.map_or(0, |id| id as i32),
                    position: Some(center),
                };
                let creative = self.creative_damage_source_id(source.causing);
                let vanilla = self.saved_refuses_damage($id as u32, damage_type, creative);
                crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
                    horizon_client::health::Hurting::Entity($id, $kind, source),
                    vanilla,
                )
            }};
        }
        // The walk visits the storages in storage order, unless a listening
        // `explosion_detonate` left the list, and then it visits exactly what
        // the list names, in its order (`explosion_detonate.rs`). The kinds
        // outside the storages (players, frames, paintings, cushions,
        // crystals, the dragon, hooks) answer no handle here: the player walk
        // and their own passes read the list for them.
        let mut listed_at = 0;
        let driven = self.vehicles_clients_move();
        let reach = squared_reach(diameter);
        loop {
            let next = if let Some(list) = self.combat.blast_hit_list.as_ref() {
                let Some(&id) = list.get(listed_at) else {
                    break;
                };
                listed_at += 1;
                self.blast_handle(id).map(|handle| (id, handle))
            } else {
                // Out of reach, `blast_hit` answers `None` and only a
                // projectile is looked at again.
                let Some(next) = self.next_entity_id(&mut cursor, |p| {
                    squared_distance(center, [p.x, p.y, p.z]) > reach
                }) else {
                    break;
                };
                Some(next)
            };
            let Some((entity, handle)) = next else {
                continue;
            };
            // A callback may discard a later original without sweeping its
            // storage yet. Removed entities no longer receive blast callbacks.
            // A discarded mob stays in its storage flagged removed, and its
            // selector target is gone, so the flag is read on its own.
            if with_entity!(self, handle, e => e.is_removed())
                || with_entity!(self, handle, e => e.selector_target())
                    .is_some_and(|target| self.target_removed(&target))
            {
                continue;
            }
            // An entity the blast's list does not name is neither hurt nor
            // pushed; without a listener the storages are the walk.
            let visited = with_entity!(self, handle, e => self.combat.visits(e.id()));
            let hit = if visited {
                let seen = hurts || knockback != 0.0;
                with_entity!(self, handle, e => self.blast_hit(e, center, diameter, &blast, seen))
            } else {
                None
            };
            let mut destroyed = false;
            if let Some(Hit {
                dist,
                exposure,
                push,
            }) = hit
            {
                let amount = damage(dist, exposure);
                match handle {
                    _ if !hurts => {}
                    EntityHandle::Mob(i) => {
                        let hurtable = teams_allow(self, self.mob_team(self.mobs[i].id));
                        let m = &mut self.mobs[i];
                        // The exploding mob is the damage source's entity, so
                        // victims it kills drop its charged-creeper loot
                        // (`Creeper.killedEntity`).
                        let source = horizon_client::mobs::Damage {
                            kind,
                            attacker: attack.living_cause.filter(|&who| who != Who::Mob(m.id)),
                            from: Some(center),
                            attacker_species: cause,
                            // `DamageSources.explosion(direct, causing)`: the
                            // exploding entity is the direct entity even when
                            // nothing caused it (an ownerless primed TNT,
                            // cart or crystal); a bed's blast has neither.
                            direct: direct.is_some(),
                            direct_on_fire: false,
                        };
                        // The push resists `EXPLOSION_KNOCKBACK_RESISTANCE`
                        // (`blast_hit`), not `KNOCKBACK_RESISTANCE`: its base is
                        // 0 for every mob type, so iron golems and ravagers are pushed.
                        let victim = m.id;
                        let hurt = hurt_mob(
                            crate::game::entity::damage_level_of!(self, &attack),
                            m,
                            hurtable,
                            cause,
                            (amount, source),
                        );
                        self.settle_creaking_hurt(victim);
                        if hurt {
                            if source.attacker == Some(Who::Player) {
                                let guest = damage_owner.2;
                                if let Some(uuid) = attack.player_uuid {
                                    self.last_hurt_by_player.insert(
                                        victim,
                                        crate::game::combat::PlayerCredit(
                                            horizon_client::lan::playerdata::ints_uuid(uuid),
                                        ),
                                    );
                                    // The exact acting player stands in the
                                    // mob's own reference too, as
                                    // `remember_mob_player_credit` leaves it.
                                    self.mobs[i].ai.name_player_hit(uuid);
                                }
                                self.bind_mob_attacker(victim, guest);
                            }
                            self.resolve_player_responsible(victim, source);
                        }
                        // Enderman.hurtServer teleports inside the hurt, before
                        // the push (the mob order stays as it was).
                        if let Err(e) = self.settle_hurt_teleports() {
                            log::warn!("Horizon: explosion: enderman teleport: {e}");
                        }
                    }
                    // `ItemEntity.hurtServer`: the damage comes off `Health`
                    // (5 to start) in f32 and the item is destroyed at zero, so
                    // a survivor keeps the health the blast left it. Stack damage
                    // resistance is resolved against this blast's damage type. A
                    // blast with a source entity under `mobGriefing` off never
                    // reaches here (`items_ignore`).
                    EntityHandle::Item(i) => {
                        let id = self.dropped[i].id as i32;
                        let blocked = blocked_damage!(id, "minecraft:item");
                        let Some(EntityHandle::Item(i)) =
                            self.refresh_entity_handle(entity, handle)
                        else {
                            continue;
                        };
                        let can_hurt = self
                            .stack_can_be_hurt_by(&self.dropped[i].stack, damage_type)
                            .unwrap_or(true);
                        let item = &mut self.dropped[i];
                        if !blocked && can_hurt {
                            item.health = (item.health as f32 - amount) as i32;
                            destroyed = item.health <= 0;
                            // `ItemEntity.hurtServer`: ENTITY_DAMAGE before it is destroyed.
                            let at = item.position;
                            self.item_damage_event(at, self.explosion_kill_credit());
                            if destroyed {
                                let item = &self.dropped[i];
                                if provenance && !(item.age == 5999 && item.pickup_delay == 32767) {
                                    gone.push((
                                        horizon_core::provenance::Destroy::Explosion,
                                        item.id,
                                        item.stack.clone(),
                                    ));
                                }
                                // Health was already reduced above. Run the shared
                                // onDestroyed path without applying damage twice.
                                destroyed_contents.extend(
                                    self.dropped[i]
                                        .hurt(0)
                                        .unwrap_or_default()
                                        .into_iter()
                                        .map(|stack| (stack, at)),
                                );
                            }
                        }
                    }
                    // `ExperienceOrb.hurtServer` takes the damage off their 5 health.
                    EntityHandle::Orb(i) => {
                        let id = self.orbs[i].id as i32;
                        if !blocked_damage!(id, "minecraft:experience_orb") {
                            let Some(EntityHandle::Orb(i)) =
                                self.refresh_entity_handle(entity, handle)
                            else {
                                continue;
                            };
                            destroyed = self.orbs[i].hurt(amount);
                        }
                    }
                    // `VehicleEntity.hurtServer` (explosions ignite TNT carts);
                    // a destroyed one is gone before the push.
                    EntityHandle::Cart(i) => {
                        let kind = self.carts[i].kind.id();
                        if !blocked_damage!(entity as i32, kind) {
                            let Some(EntityHandle::Cart(i)) =
                                self.refresh_entity_handle(entity, handle)
                            else {
                                continue;
                            };
                            self.hurt_cart(
                                i,
                                amount,
                                false,
                                true,
                                super::minecarts::CartHit::attributed(blast_by),
                            );
                        }
                    }
                    // `VehicleEntity.hurtServer`: damage * 10, broken past 40.
                    // The damage event's source is the blast's cause.
                    EntityHandle::Boat(i) => {
                        let kind = self.boats[i].entity_type();
                        if !blocked_damage!(entity as i32, &kind) {
                            let Some(EntityHandle::Boat(i)) =
                                self.refresh_entity_handle(entity, handle)
                            else {
                                continue;
                            };
                            self.hurt_boat_by(i, amount, false, self.explosion_kill_credit());
                        }
                    }
                    // `hurtServer` does nothing to the rest.
                    _ => {}
                }
                if destroyed {
                    match self.refresh_entity_handle(entity, handle) {
                        Some(EntityHandle::Item(i)) => {
                            // The stack goes with it: without it mods' leave search
                            // the list for the item.
                            let (id, stack) = (self.dropped[i].id, self.dropped[i].stack.clone());
                            self.note_leave(id, mod_api::LeaveReason::Discarded, Some(&stack));
                            self.dropped.remove(i);
                        }
                        Some(EntityHandle::Orb(i)) => {
                            self.orbs.remove(i);
                        }
                        _ => {}
                    }
                }
                let k = f64::from(knockback);
                let mut velocity = [push.x * k, push.y * k, push.z * k];
                self.native_explosion_knockback(
                    self.dim.id(),
                    center,
                    blocks,
                    Some(entity),
                    &mut velocity,
                );
                let push = Vec3::new(velocity[0], velocity[1], velocity[2]);
                // A destroyed item or orb is out of its list: looking for it would read
                // the whole list, to find nothing to push.
                if destroyed {
                    continue;
                }
                let Some(handle) = self.refresh_entity_handle(entity, handle) else {
                    continue;
                };
                let driver = driven.iter().find(|&&(vehicle, _)| vehicle == entity);
                match handle {
                    // `getControllingPassengerOrSelf` is a `ServerPlayer`: its client moves the
                    // vehicle (`canSimulateMovement` is false here) and adds the push.
                    _ if let Some(&(_, conn)) = driver => pushed.push(ExplosionPush {
                        conn,
                        vehicle: Some(entity),
                        push: velocity,
                    }),
                    EntityHandle::Cart(i) => {
                        self.carts.update(i, |cart| cart.push_from_explosion(push))
                    }
                    EntityHandle::Boat(i) => {
                        self.boats.update(i, |boat| boat.push_from_explosion(push))
                    }
                    EntityHandle::Tnt(i) => cursor.push_tnt(&mut self.tnts, i, push),
                    other => with_entity_mut!(self, other, e => e.push_from_explosion(push)),
                }
                // After the push, as vanilla: a redirectable projectile
                // becomes the blast's causing entity's.
                if let EntityHandle::Projectile(i) = handle {
                    self.blast_set_projectile_owner(i, &damage_owner);
                }
            } else if visited {
                // No push reached it (a wind charge's motion stays), but a
                // redirectable projectile in reach still changes hands.
                self.blast_redirect_projectile(handle, center, diameter, &blast, &damage_owner);
            }
        }
        // The original target walk is finished: released contents cannot be
        // hurt or pushed by the explosion that destroyed their container.
        self.spawn_destroyed_contents_observed(destroyed_contents, gone);
        self.native_leaves_flush_after_blast();
        // Frames, paintings, cushions and armour stands last: vanilla lists
        // the entities in reach before hurting any, so the items they drop
        // here are neither destroyed nor pushed by the same blast.
        // BlockAttachedEntity.kill / ArmorStand.kill credit DamageSource.getEntity.
        // VehicleEntity.destroy above uses Entity.kill and keeps the vehicle as source.
        if hurts {
            self.explosion_breaks_frames(center, diameter, interaction);
            self.explosion_breaks_decorations(center, diameter, interaction);
        }
        pushed
    }

    /// Decoration kills credit `DamageSource.getEntity`: the explicit blast
    /// cause, including a TNT igniter or the player who broke an end crystal.
    pub(super) fn explosion_kill_credit(&self) -> Option<super::commands::Target> {
        use super::commands::Target;
        // An explicit crystal or cart source names its own cause.
        if let Some(cause) = &self.combat.explicit_explosion_cause {
            return cause.as_ref().map(|cause| {
                if cause.player {
                    cause.guest.map_or(Target::Player, Target::Guest)
                } else if cause.species.is_some() {
                    Target::Mob(cause.entity.0)
                } else {
                    // A species-less cause is a projectile (an ownerless
                    // arrow is its own causing entity): keep it one, not a
                    // mob id no mob has, so a cart this blast primes
                    // records the arrow as its ignition.
                    Target::Projectile(cause.entity.0)
                }
            });
        }
        // A primed TNT's owner names the blast before any mob does; a mob's UUID
        // in its `owner` is that mob, not the player in place.
        if let Some((id, _)) = self.combat.blast_owner {
            return Some(if self.combat.blast_owner_player {
                self.combat
                    .blast_guest
                    .map_or(Target::Player, Target::Guest)
            } else {
                Target::Mob(id)
            });
        }
        if let Some((id, _)) = self.blast_attacker() {
            return Some(Target::Mob(id));
        }
        self.crystal_blast_player()
    }
    /// Decoration hurt checks use the damage source's cause (`instanceof Mob`),
    /// unlike vehicles, which use the explosion's indirect source.
    pub(super) fn blast_spares_decorations(&self, interaction: BlockInteraction) -> bool {
        blast_spares_decorations(
            self.blast_griefs(),
            interaction,
            self.blast_mob_refused(),
            self.combat.explosion_in_water,
        )
    }
    /// `ServerExplosion.shouldAffectBlocklikeEntities`'s griefing read:
    /// `canEntityGrief` for the exploding entity (`this.source`), the rule without one.
    fn blast_griefs(&self) -> bool {
        self.can_entity_grief(self.combat.explosion_source)
    }
    /// A mob causes the blast (`source.getEntity() instanceof Mob`) and
    /// `canEntityGrief` refuses it: decorations take no harm.
    fn blast_mob_refused(&self) -> bool {
        // No listener and the rule on: no mob is refused, and no cause is looked up.
        if !Game::grief_hooked(self)
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
        {
            return false;
        }
        // The mob the damage names (an explicit cause only when it is a mob), found once.
        let mob = match &self.combat.explicit_explosion_cause {
            Some(cause) => cause
                .as_ref()
                .filter(|c| c.species.is_some())
                .map(|c| c.entity.0),
            None => self.blast_attacker().map(|(id, _)| id),
        };
        mob.is_some_and(|id| !self.can_entity_grief(Some(id)))
    }
    /// `Entity.isInWater` for an entity box: `updateFluidInteraction` over the box.
    pub(super) fn bounds_in_water(&self, bounds: horizon_core::geometry::Aabb) -> bool {
        // The water question reads blocks and fluids, never teams: the teams pass of `mob_world_base` is an
        // O(entities) walk, made for every blast, and its answer would not be read.
        self.mob_world_base_without_teams(&[])
            .fluids(bounds, bounds.max_position().y)
            .in_water
    }
    /// `ServerExplosion.hurtEntities` for paintings, cushions and armour
    /// stands (item frames: `explosion_breaks_frames`). A painting or cushion
    /// in reach is killed and dropped (`BlockAttachedEntity.hurtServer`,
    /// `Painting.dropItem`, `Cushion.dropItem`). An armour stand that is
    /// neither invisible nor a marker breaks (`ArmorStand.hurtServer` with
    /// `IS_EXPLOSION`: `brokenByAnything`, then `kill`): its equipment drops,
    /// the stand itself does not.
    fn explosion_breaks_decorations(
        &mut self,
        center: [f64; 3],
        diameter: f64,
        interaction: BlockInteraction,
    ) {
        // An armour stand is no `BlockAttachedEntity`: a source in water does not spare it.
        let spares_stands = blast_spares_decorations(
            self.blast_griefs(),
            interaction,
            self.blast_mob_refused(),
            false,
        );
        if !self.blast_spares_decorations(interaction) {
            self.explosion_breaks_hanging(center, diameter);
        }
        if spares_stands {
            return;
        }
        // `DamageSources.explosion`: a caused blast is `player_explosion`.
        let cause = self.blast_attacker().map(|(id, _)| id);
        let damage_type = self.blast_damage_type();
        let causing = cause.unwrap_or(0);
        let mut i = 0;
        while i < self.armor_stands.len() {
            let a = &self.armor_stands[i];
            let p = a.position;
            if !super::armor_stands::spared_by_blast(a)
                && self.combat.visits(a.id)
                && blast_reaches(center, diameter, [p.x, p.y, p.z])
            {
                let id = a.id;
                let source = horizon_client::health::HurtSource {
                    damage_type,
                    causing: causing as i32,
                    direct: causing as i32,
                    position: Some(center),
                };
                let creative = self.creative_damage_source_id(source.causing);
                let vanilla = self.saved_refuses_damage(id, damage_type, creative);
                if crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
                    horizon_client::health::Hurting::ArmorStand(id as i32, source),
                    vanilla,
                ) {
                    i += 1;
                    continue;
                }
                self.break_armor_stand_by_anything(i, damage_type, causing);
            } else {
                i += 1;
            }
        }
    }
    /// `ExplosionEvent.Start` for the explosion `start`: true when a mod
    /// cancels it, and nothing of it happens.
    pub(in crate::game) fn explosion_start_cancelled(
        &mut self,
        start: &ExplosionStart<'_>,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::ExplosionStart) {
            return false;
        }
        let mut cancel = false;
        self.native_explosion_start(start, &mut cancel);
        cancel
    }
    /// Paintings and cushions in reach. No `isInvulnerableToBase` refusal:
    /// vanilla's blast kills blocklike entities without going through
    /// `hurtServer`, so a saved-`Invulnerable` painting breaks to an
    /// ownerless blast too (the frame-projectile parity harness's blast
    /// lanes); cushions take the same loop.
    fn explosion_breaks_hanging(&mut self, center: [f64; 3], diameter: f64) {
        let mut i = 0;
        while i < self.paintings.len() {
            // HangingEntity.recalculateBoundingBox: a painting stands at the
            // centre of its box.
            let (lo, hi) = self.paintings[i].bounds();
            let at = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
            // A painting a mod keeps stays at `i`.
            if !(self.combat.visits(self.paintings[i].id)
                && blast_reaches(center, diameter, at)
                && self.break_painting_by(i, false, self.explosion_kill_credit()))
            {
                i += 1;
            }
        }
        let mut i = 0;
        while i < self.cushions.len() {
            let p = self.cushions[i].position;
            if self.combat.visits(self.cushions[i].id)
                && blast_reaches(center, diameter, [p.x, p.y, p.z])
            {
                self.break_cushion_by(i, self.explosion_kill_credit());
            } else {
                i += 1;
            }
        }
    }
}
