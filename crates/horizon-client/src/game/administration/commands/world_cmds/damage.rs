// `/damage` command execution and entity damage dispatch.
/// Queue bookkeeping for synchronous command damage, preserving prior requests
/// and unrelated events. The existing game policy handles each extracted request.
fn take_new_reinforcements(events: &mut Vec<MobEvent>, queued: usize) -> Vec<(u32, Who)> {
    let mut requests = Vec::new();
    let mut index = 0;
    events.retain(|event| {
        let new = index >= queued;
        index += 1;
        if new && let MobEvent::Reinforcements { mob, target } = event {
            requests.push((*mob, *target));
            false
        } else {
            true
        }
    });
    requests
}

impl Game<'_> {
    // ---- /damage ----------------------------------------------------------------

    /// The `DamageKind` of a damage type id, for the sources the engine's own
    /// hurt paths take (`DamageCommand`'s, `EntityRef::hurt`'s and a mod
    /// effect's). A type the engine has no kind of its own for keeps its
    /// registry id and tags as a `DamageKind::Named`.
    pub(in crate::game) fn damage_kind(catalog: &DamageCatalog, ty: &str) -> DamageKind {
        match ty.trim_start_matches("minecraft:") {
            "player_attack" => DamageKind::PlayerAttack,
            "mace_smash" => DamageKind::MaceSmash,
            "spear" => DamageKind::Spear,
            "mob_attack" => DamageKind::MobAttack,
            "mob_attack_no_aggro" => DamageKind::MobAttackNoAggro,
            "arrow" => DamageKind::Arrow,
            "trident" => DamageKind::Trident,
            "thrown" | "mob_projectile" => DamageKind::Thrown,
            "fireball" | "unattributed_fireball" => DamageKind::Fireball,
            "wither_skull" => DamageKind::WitherSkull,
            "explosion" | "player_explosion" | "bad_respawn_point" => DamageKind::Explosion,
            "fall" | "ender_pearl" => DamageKind::Fall,
            "fly_into_wall" => DamageKind::FlyIntoWall,
            "on_fire" => DamageKind::OnFire,
            "in_fire" => DamageKind::InFire,
            "hot_floor" => DamageKind::HotFloor,
            "campfire" => DamageKind::Campfire,
            "lava" => DamageKind::Lava,
            "drown" => DamageKind::Drown,
            "dry_out" => DamageKind::DryOut,
            "magic" => DamageKind::Magic,
            "indirect_magic" => DamageKind::IndirectMagic,
            // `DamageCommand.damage`: keep `dragonBreath` and its `#no_knockback` tag.
            "dragon_breath" => DamageKind::Named(horizon_client::mobs::NamedDamage::new(
                "minecraft:dragon_breath",
                horizon_client::mobs::NamedDamage::BYPASSES_ARMOR
                    | horizon_client::mobs::NamedDamage::PANIC_CAUSES
                    | horizon_client::mobs::NamedDamage::NO_KNOCKBACK,
            )),
            "sting" => DamageKind::Sting,
            "cactus" => DamageKind::Cactus,
            "sweet_berry_bush" => DamageKind::SweetBerryBush,
            "freeze" => DamageKind::Freeze,
            "in_wall" => DamageKind::InWall,
            "thorns" => DamageKind::Thorns,
            "cramming" => DamageKind::Cramming,
            "falling_anvil" => DamageKind::FallingAnvil,
            "falling_block" => DamageKind::FallingBlock,
            "fireworks" => DamageKind::Fireworks,
            "generic_kill" => DamageKind::GenericKill,
            "lightning_bolt" => DamageKind::LightningBolt,
            "out_of_world" => DamageKind::OutOfWorld,
            "outside_border" => DamageKind::OutsideBorder,
            "sonic_boom" => DamageKind::SonicBoom,
            "spit" => DamageKind::Spit,
            "stalagmite" => DamageKind::Stalagmite,
            "starve" => DamageKind::Starve,
            "sulfur_cube_hot" => DamageKind::SulfurCubeHot,
            "wind_charge" => DamageKind::WindCharge,
            "wither" => DamageKind::Wither,
            "generic" => DamageKind::Generic,
            _ => {
                NamedDamage::registered(catalog, ty).map_or(DamageKind::Generic, DamageKind::Named)
            }
        }
    }
    /// `DamageCommand.damage`: apply its source and report an accepted hit.
    pub(super) fn cmd_damage(&mut self, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let amount = match ctx.get("amount") {
            Some(Arg::Float(a)) => *a,
            _ => 0.0,
        };
        let ty = match ctx.get("damageType") {
            Some(Arg::Resource(t)) => t.clone(),
            _ => "minecraft:generic".into(),
        };
        let by = match ctx.get("entity") {
            Some(Arg::Entity(_)) => self.entities(ctx, "entity", false)?.first().copied(),
            _ => None,
        };
        let cause = match ctx.get("cause") {
            Some(Arg::Entity(_)) => self.entities(ctx, "cause", false)?.first().copied(),
            _ => None,
        };
        let from = match ctx.get("location") {
            Some(Arg::Coords(_)) => self.position_arg(ctx, "location"),
            _ => by.and_then(|t| self.where_held(t, |g| g.target_position(t))),
        };
        // Destruction can remove the target before its success message is built.
        let name = self
            .where_held(target, |g| {
                let removed_name = g.removed_display_name(target);
                g.hurt_target(target, amount, &ty, by, cause, from)
                    .then(|| {
                        removed_name
                            .filter(|_| {
                                g.target_removed(&target) || g.target_position(target).is_none()
                            })
                            .unwrap_or_else(|| g.target_name(target))
                    })
            })
            .ok_or_else(|| err("commands.damage.invulnerable", &[]))?;
        self.feedback(Text::translate(
            "commands.damage.success",
            &[
                Text::literal(horizon_core::java_number::float_to_string(amount)),
                name,
            ],
        ));
        Ok(1)
    }

    /// `DamageCommand.damage`'s routing, the engine's one damage entry by
    /// kind: the player and mob hurt paths (the direct and causing entity
    /// and the source position kept, the death message and thorns credited
    /// to the causing one), the item, vehicle, dragon and crystal branches.
    /// False when the kind refuses the damage. `EntityRef::hurt` (arismoko/horizon#924)
    /// enters here too — there is no second damage pipeline.
    pub(in crate::game) fn hurt_target(
        &mut self,
        target: Target,
        amount: f32,
        ty: &str,
        by: Option<Target>,
        cause: Option<Target>,
        from: Option<[f64; 3]>,
    ) -> bool {
        // Check the world's damage registry before a target-specific path can
        // mutate state or map the source to a DamageKind.
        let Some(id) = self.health_resources.damage.id(ty) else {
            return false;
        };
        let mut attack = match by {
            Some(direct) => self.where_held(direct, |g| g.entity_attack(cause.or(by), by)),
            None => self.entity_attack(cause, None),
        };
        // The direct entity's level may not hold the causing one.
        if let Some(causing @ Target::Mob(id)) = cause {
            attack.held = self.where_held(causing, |g| g.attack_of(id as i32).held);
        }
        // A mob or dragon can receive `mob_projectile` or `thrown` through the
        // same combat kind, but a pack may mute just one of the two.
        if matches!(target, Target::Mob(_) | Target::Dragon(_)) {
            attack.explicit_no_hurt_sound = Some(
                self.health_resources
                    .damage
                    .in_tag(id, "minecraft:no_hurt_sound"),
            );
        }
        // A guest acting as @s occupies the local player slot. `attack_of`
        // only supplies the world's owner UUID for that slot.
        if attack.living_cause == Some(Who::Player) && attack.player_uuid.is_none() {
            let guest = match cause.or(by) {
                Some(Target::Guest(conn)) => Some(conn),
                _ => self.lan_acting,
            };
            attack.player_uuid = self.player_uuid_of(guest);
        }
        // A projectile named as the direct entity lends its compound as a shot one does.
        if let Some(shot @ (Target::Projectile(_) | Target::Trident(_) | Target::Rocket(_))) = by {
            attack.direct_nbt = self
                .predicate_nbt(|g| g.command_target_nbt(shot))
                .map(std::sync::Arc::new);
        }
        self.with_attack(attack, |g| {
            g.hurt_target_from_source(target, amount, ty, by, cause, from)
        })
    }

    /// `DamageCommand.damage` and `DamageSources.explosion`: preserve the
    /// actual classes of the two entities independently of the damage type.
    pub(in crate::game) fn entity_attack(
        &self,
        causing: Option<Target>,
        direct: Option<Target>,
    ) -> horizon_client::health::Attack {
        let attacker = causing.and_then(|t| self.network_entity_id(t));
        let mut attack = self.command_attack(attacker.unwrap_or(0), direct);
        attack.living_cause = match causing {
            Some(Target::Player | Target::Guest(_)) if attacker.is_some() => Some(Who::Player),
            // An armor stand is a LivingEntity attacker: it is recorded like a
            // mob (shared entity id namespace), so the victim saves its UUID
            // as last_hurt_by_mob.
            Some(Target::Mob(id) | Target::Stand(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        attack
    }

    /// `DamageCommand.damage`: an explicit direct entity keeps its actual class and weapon.
    fn command_attack(
        &self,
        attacker: i32,
        direct: Option<Target>,
    ) -> horizon_client::health::Attack {
        let mut attack = self.attack_of(attacker);
        attack.direct = Some(
            direct
                .and_then(|target| self.network_entity_id(target))
                .unwrap_or(0),
        );
        match direct {
            Some(
                Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Stand(_)
                | Target::Dragon(_),
            ) => {
                attack.direct_is_living = true;
            }
            Some(target @ (Target::Rocket(id) | Target::Hook(id))) => {
                let kind = if matches!(target, Target::Rocket(_)) {
                    "minecraft:firework_rocket"
                } else {
                    "minecraft:fishing_bobber"
                };
                attack.projectile = Some(id as i32);
                attack.projectile_entity = self.target_position(target).map(|at| (kind, at));
            }
            Some(Target::Projectile(id)) => {
                if let Some(shot) = self.creatures.projectiles.iter().find(|shot| shot.id == id) {
                    Self::set_projectile_attack(&mut attack, shot);
                }
            }
            Some(Target::Trident(id)) => {
                if let Some(shot) = self.tridents.iter().find(|shot| shot.id == id) {
                    attack.projectile = Some(id as i32);
                    attack.projectile_entity = Some((
                        "minecraft:trident",
                        [shot.position.x, shot.position.y, shot.position.z],
                    ));
                    attack.projectile_is_arrow = true;
                    attack.projectile_motion = Some([shot.velocity.x, shot.velocity.z]);
                    Self::set_projectile_weapon(&mut attack, Some(&shot.stack));
                }
            }
            _ => {}
        }
        attack
    }

    /// `DamageSource.getDirectEntity` of `/damage ... by`: the type of the `by`
    /// entity (`Some(None)`: no direct entity). `None` when it has no type.
    fn command_direct_type(&mut self, by: Option<Target>) -> Option<Option<String>> {
        match by {
            None => Some(None),
            Some(t) => {
                let ty = self.where_held(t, |g| g.target_type(t));
                (!ty.is_empty()).then_some(Some(ty))
            }
        }
    }

    fn hurt_target_from_source(
        &mut self,
        target: Target,
        amount: f32,
        ty: &str,
        by: Option<Target>,
        cause: Option<Target>,
        from: Option<[f64; 3]>,
    ) -> bool {
        match target {
            // The causing mob is the one the hit is credited to; the source
            // position gives the knockback its direction. `DamageCommand` is
            // `hurtServer` only, so the victim's Thorns don't answer it.
            Target::Player | Target::Guest(_) => {
                // `DamageSource(type, by, cause)`: the death message names the
                // causing entity, else the direct one. A mob is noted by
                // `hurt_player_from`, a player here.
                let named = match cause.or(by) {
                    Some(t @ (Target::Player | Target::Guest(_))) => Some(self.target_name(t)),
                    _ => None,
                };
                // `getLastHurtByMob` names the causing player; the victim's
                // tame wolf reads this to defend its owner.
                let player_attacker = match cause.or(by) {
                    Some(t @ (Target::Player | Target::Guest(_))) => self
                        .network_entity_id(t)
                        .and_then(|id| u32::try_from(id).ok()),
                    _ => None,
                };
                let attacker = match cause.or(by) {
                    Some(Target::Mob(i)) => Some(Some(i)),
                    _ => Some(None),
                };
                // `DamageSource.isCreativePlayer`: a creative player's hit
                // passes the victim's invulnerability (arismoko/horizon#916).
                let creative_source = self.creative_source_of(cause.or(by));
                // resolvePlayerResponsibleForDamage: remember the causing player's UUID.
                let by_player = match cause.or(by) {
                    Some(Target::Player) => self.lan_acting,
                    Some(Target::Guest(conn)) => Some(conn),
                    _ => None,
                }
                .and_then(|conn| self.command_guest(conn))
                .map(|g| crate::game::combat::PlayerCredit(g.uuid));
                let now = self.world.game_time;
                let attack = self.current_attack();
                self.for_player(target, |g| {
                    g.with_attack(attack, |g| {
                        if let (Some(name), Some(id)) = (named, player_attacker) {
                            g.note_player_attacker(ty, id, name, None);
                        }
                        let hurt = g.hurt_player_from(amount, from, ty, attacker, creative_source);
                        if hurt && let Some(credit) = by_player {
                            g.combat.note_hurt_by_player(credit, now);
                        }
                        hurt
                    })
                })
                .unwrap_or(false)
            }
            Target::Mob(id) => {
                let attacker = self.combat.attack().living_cause;
                let attacker_species = match attacker {
                    Some(Who::Mob(i)) => self.where_held(Target::Mob(i), |g| {
                        g.mobs.iter().find(|m| m.id == i).map(|m| m.species())
                    }),
                    _ => None,
                };
                let damage = Damage {
                    kind: Self::damage_kind(&self.health_resources.damage, ty),
                    attacker,
                    from,
                    attacker_species,
                    // The command's cause/by entities are its causing and
                    // direct entities.
                    direct: cause.is_some() || by.is_some(),
                    direct_on_fire: false,
                };
                // `Shulker.hurtServer`: damage tagged `is_projectile` whose direct entity is a shulker
                // bullet is a hit by one, whatever sent it.
                let bullet = by.is_some_and(|by| {
                    self.where_held(by, |g| g.target_type(by) == "minecraft:shulker_bullet")
                }) && self.health_resources.damage.id(ty).is_some_and(|kind| {
                    self.health_resources
                        .damage
                        .in_tag(kind, "minecraft:is_projectile")
                });
                // DamageSource.getEntity is the causing player, even when
                // another client issued the command or supplied the direct entity.
                let guest = match cause.or(by) {
                    Some(Target::Guest(conn)) if self.lan_acting != Some(conn) => Some(conn),
                    _ => None,
                };
                // `DamageSource.getDirectEntity`: the command's `by` entity, which the
                // damage type cannot name (`/damage ... trident by @s` has a player direct).
                let direct_type = self.command_direct_type(by);
                // Capture before as_guest changes who occupies the local player slot.
                let direct_holder = by.and_then(|t| {
                    self.holder_name(t)
                        .map(|name| Box::new((name, cause.is_none_or(|c| c == t))))
                });
                // Keep the source in scope across the replaceable mob damage call.
                let previous_bullet_damage =
                    std::mem::replace(&mut self.command_damage_by_shulker_bullet, bullet);
                let hurt = if let Some(conn) = guest {
                    let attack = self.current_attack();
                    let hurt = self
                        .as_guest(conn, |g| {
                            let hurt =
                                g.with_attack(attack, |g| g.command_damage_mob(id, amount, damage));
                            // `DamageSource.getDirectEntity` as the command built it, for
                            // the death message's advancement and loot views.
                            if hurt
                                && let Some(direct) = &direct_type
                                && let Some(m) = g.mobs.iter_mut().find(|m| m.id == id)
                            {
                                m.last_direct = Some(direct.clone());
                                m.last_direct_holder = direct_holder;
                            }
                            hurt
                        })
                        .unwrap_or(false);
                    if hurt {
                        self.bind_mob_attacker(id, Some(conn));
                    }
                    hurt
                } else {
                    let hurt = self.command_damage_mob(id, amount, damage);
                    if hurt
                        && let Some(direct) = &direct_type
                        && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                    {
                        m.last_direct = Some(direct.clone());
                        m.last_direct_holder = direct_holder;
                    }
                    hurt
                };
                self.command_damage_by_shulker_bullet = previous_bullet_damage;
                hurt
            }
            Target::Item(id) => self.hurt_item_entity(id, amount, ty, by, cause.or(by), from),
            Target::Orb(id) => self.hurt_orb_entity(id, amount, ty, by, cause.or(by), from),
            Target::Boat(_) | Target::Cart(_) => {
                self.command_damage_vehicle(target, amount, ty, by, cause.or(by), from)
            }
            Target::Dragon(id) => {
                // `DamageSource.getDirectEntity`: the command's `by` entity.
                let direct_type = self.command_direct_type(by);
                let previous = std::mem::replace(
                    &mut self.fight.command_direct,
                    direct_type.map(|ty| (ty, from)),
                );
                let hurt = self.command_damage_dragon(
                    id,
                    amount,
                    ty,
                    Self::damage_kind(&self.health_resources.damage, ty),
                    (
                        by,
                        cause.or(by),
                        from.map(|[x, y, z]| horizon_core::geometry::Vec3::new(x, y, z)),
                    ),
                );
                self.fight.command_direct = previous;
                hurt
            }
            Target::Crystal(id) => self.command_damage_crystal(id, ty, by, cause.or(by), from),
            Target::Stand(id) => self.command_damage_stand(id, ty, cause.or(by)),
            Target::Frame(id) => self.command_damage_frame(id, ty, cause.or(by)),
            Target::Painting(id) => self.command_damage_painting(id, ty, cause.or(by)),
            Target::Cushion(id) => self.command_damage_cushion(id, ty, cause.or(by)),
            _ => false,
        }
    }

    /// `Entity.isInvulnerableToBase` for a hanging decoration: its
    /// `Invulnerable` tag, which `#bypasses_invulnerability` and a creative
    /// player pass. The damage type, when the hit may go on.
    fn hanging_damage_type(
        &self,
        id: u32,
        damage_type: &str,
        creative: bool,
    ) -> Option<horizon_world::damage_source::DamageTypeId> {
        let registry = &self.health_resources.damage;
        let kind = registry.id(damage_type)?;
        let invulnerable = self
            .persist
            .raw
            .get(&id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Invulnerable"));
        if invulnerable && !creative && !registry.in_tag(kind, "minecraft:bypasses_invulnerability")
        {
            return None;
        }
        Some(kind)
    }

    /// `BlockAttachedEntity.hurtServer`'s `mobGriefing` refusal of a mob's hit.
    fn mob_griefing_refuses(&self, causing: Option<Target>) -> bool {
        !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
    }

    /// `ItemFrame.hurtServer`: a filled frame gives its item up (unless the
    /// source is an explosion, which breaks it whole); a fixed one only gives
    /// way to a creative player or `#bypasses_invulnerability`.
    fn command_damage_frame(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.item_frames.iter().position(|f| f.id == id) else {
            return false;
        };
        let (creative, _) = self.causing_abilities(causing);
        let Some(kind) = self.hanging_damage_type(id, damage_type, creative) else {
            return false;
        };
        if self.item_frames[i].fixed {
            // `ItemFrame.canHurtWhenFixed`, then `BlockAttachedEntity.hurtServer`.
            if (!creative
                && !self
                    .health_resources
                    .damage
                    .in_tag(kind, "minecraft:bypasses_invulnerability"))
                || self.mob_griefing_refuses(causing)
            {
                return false;
            }
            // `ItemFrame.dropItem` does nothing for a fixed frame: its item is
            // removed with the frame, after the break is accepted.
            return self.hit_frame_from(i, true, causing, creative);
        }
        // `ItemFrame.shouldDamageDropItem`: not an explosion, and something held.
        let explosion = self
            .health_resources
            .damage
            .in_tag(kind, "minecraft:is_explosion");
        let with_frame = explosion || self.item_frames[i].item.is_none();
        if with_frame && self.mob_griefing_refuses(causing) {
            return false;
        }
        self.hit_frame_from(i, with_frame, causing, creative)
    }

    /// `BlockAttachedEntity.hurtServer` from `/damage` for a painting:
    /// `Painting.hurtServer` kills it, then `dropItem` drops it.
    fn command_damage_painting(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.paintings.iter().position(|p| p.id == id) else {
            return false;
        };
        let (creative, _) = self.causing_abilities(causing);
        if self
            .hanging_damage_type(id, damage_type, creative)
            .is_none()
            || self.mob_griefing_refuses(causing)
        {
            return false;
        }
        let by_player = matches!(causing, Some(Target::Player | Target::Guest(_)));
        self.break_painting_by(i, by_player, causing)
    }

    /// `Cushion.hurtServer`: refused for a causing player who may not build or
    /// may not interact there, else `BlockAttachedEntity.hurtServer`.
    fn command_damage_cushion(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.cushions.iter().position(|c| c.id == id) else {
            return false;
        };
        let (creative, may_build) = self.causing_abilities(causing);
        if self
            .hanging_damage_type(id, damage_type, creative)
            .is_none()
            || self.mob_griefing_refuses(causing)
        {
            return false;
        }
        let pos = self.cushions[i].pos;
        if matches!(causing, Some(Target::Player | Target::Guest(_)))
            && (!may_build
                || !self.may_interact_at(horizon_core::position::BlockPos::new(
                    pos[0], pos[1], pos[2],
                )))
        {
            return false;
        }
        self.break_cushion_by(i, causing);
        true
    }

    /// `VehicleEntity.hurtServer`: report acceptance even when the vehicle survives.
    /// `by` is the `DamageSource`'s direct entity, `causing` its causing entity.
    fn command_damage_vehicle(
        &mut self,
        target: Target,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let registry = &self.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return false;
        };
        let creative = self.creative_source_of(causing);
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => return false,
        };
        let vanilla = self.saved_refuses_damage(id, damage_type, creative);
        let ignites = registry.in_tag(kind, "minecraft:is_fire")
            || registry.in_tag(kind, "minecraft:is_explosion");
        let entity_kind = match target {
            Target::Boat(_) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.entity_type()),
            Target::Cart(_) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.kind.id().to_owned()),
            _ => None,
        };
        let Some(entity_kind) = entity_kind else {
            return false;
        };
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => {
                crate::game::native_entities::target_id(target).map_or(0, |id| id as i32)
            }
            None => 0,
        };
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing: entity_id(causing),
            direct: entity_id(direct),
            position,
        };
        if crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id as i32, &entity_kind, source),
            vanilla,
        ) {
            return false;
        }
        match target {
            Target::Boat(_) => self.boats.iter().position(|b| b.id == id).is_some_and(|i| {
                self.hurt_boat_result(i, amount, creative, causing)
                    .is_some()
            }),
            Target::Cart(_) => self.carts.iter().position(|c| c.id == id).is_some_and(|i| {
                self.hurt_cart_result(
                    i,
                    amount,
                    creative,
                    ignites,
                    CartHit::command(direct, causing),
                )
            }),
            _ => false,
        }
    }

    /// `DamageCommand.damage`: retain the accepted hit's player context and run
    /// `Zombie.hurtServer`'s reinforcement requests before the command returns.
    /// Health-changing hits also raise their damage vibration before return.
    pub(super) fn command_damage_mob(&mut self, id: u32, amount: f32, damage: Damage) -> bool {
        let attack = self.combat.attack();
        let by_shulker_bullet = self.command_damage_by_shulker_bullet;
        let mut reinforcements = Vec::new();
        let mut health_changed = false;
        let mut dealt = (0, 0);
        let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
            let queued = m.outbox.len();
            let old_health = m.health;
            m.dealt_resisted = 0;
            m.dealt_absorbed = 0;
            let hurt = m.damage(
                crate::game::entity::damage_level_of!(self, attack),
                amount,
                damage,
            );
            dealt = (
                std::mem::take(&mut m.dealt_resisted),
                std::mem::take(&mut m.dealt_absorbed),
            );
            health_changed = hurt && m.health != old_health;
            if hurt && by_shulker_bullet {
                horizon_client::mobs::shulker::hit_by_bullet(m);
            }
            if hurt {
                reinforcements = take_new_reinforcements(&mut m.outbox, queued);
            }
            hurt
        });
        self.settle_creaking_hurt(id);
        // `getDamageAfterMagicAbsorb` and `actuallyHurt` credit the causing `ServerPlayer`
        // (`by <player>`), the player in place here, with what Resistance and absorption took.
        if damage.attacker == Some(Who::Player) {
            self.award_dealt_stats(dealt.0, dealt.1);
        }
        if hurt {
            self.resolve_player_responsible(id, damage);
            if damage.attacker == Some(Who::Player) {
                self.remember_mob_player_credit(id);
                self.bind_mob_attacker(id, self.lan_acting);
            }
            if health_changed {
                self.mob_damage_event(id);
            }
        }
        for (mob, target) in reinforcements {
            self.call_reinforcements(mob, target);
        }
        // Enderman.hurtServer's teleport, refused hit or not, before the command returns.
        if let Err(e) = self.settle_hurt_teleports() {
            log::warn!("Horizon: /damage: enderman teleport: {e}");
        }
        hurt
    }
}
