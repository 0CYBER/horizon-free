//! Resolve contact before applying the landed projectile's effects.
use super::*;
use horizon_client::mobs::Aim;

impl Game<'_> {
    pub(super) fn resolve_projectile_contact(
        &mut self,
        p: &Projectile,
        hit: Hit,
        pearl_impact: Option<crate::game::native_projectiles::PearlImpact>,
    ) -> Result<()> {
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block { pos, at, face } = hit
            && face != [0; 3]
        {
            self.projectile_block_impact(&ProjectileHitter::of(p), pos, at, face)?;
            self.projectile_breaks_block(p, pos);
            // An arrow's own tick lights what it hits (`ArrowEvent::Block`).
            if p.arrow.is_none() && p.on_fire() && p.fire_ticks > 0 {
                self.burning_projectile_hit(&ProjectileHitter::of(p), p.owner_uuid, pos);
            }
        }
        self.combat.projectile_owner = match p.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        self.combat.projectile_direct = match hit {
            Hit::Entity {
                who: Who::Player, ..
            } => Some(self.target_name(crate::game::commands::Target::Projectile(p.id))),
            _ => None,
        };
        let at = match hit {
            Hit::Entity { at, .. } | Hit::Block { at, .. } => at,
            Hit::None => return Ok(()),
        };
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block { pos, face, .. } = hit
            && face != [0; 3]
        {
            // AbstractArrow.onHitBlock sticks the arrow only after the block saw it.
            let struck = horizon_client::arrows::before_block_hit(p);
            let hitter = ProjectileHitter::of(&struck);
            self.target_block_hit(&hitter, |g| g.projectile_nbt(&struck), pos, at, face);
        }
        if let Hit::Entity {
            who: Who::Mob(id),
            at,
        } = hit
            && p.kind != ProjectileKind::EnderPearl
            && self.lan_projectile_hit(p, id, at)
        {
            return Ok(());
        }
        // AbstractArrow.onHitEntity and AbstractWindCharge.onHitEntity
        // record contact before asking the victim to take damage. A trident
        // overrides the former, even though it also carries arrow state.
        if let Hit::Entity { who, .. } = hit
            && p.owner.is_some()
            && matches!(
                p.kind,
                ProjectileKind::Arrow { .. }
                    | ProjectileKind::WindCharge
                    | ProjectileKind::BreezeWindCharge
            )
        {
            let target = match who {
                Who::Player => Some(self.own_entity_id() as u32),
                Who::Mob(id) => matches!(
                    self.level_entity(id as i32),
                    Some(
                        crate::game::commands::Target::Mob(_)
                            | crate::game::commands::Target::Stand(_)
                    )
                )
                .then_some(id),
            };
            self.remember_projectile_target(p, target);
        }
        // An armor stand or an item frame (`projectile_targets.rs`).
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && (self.projectile_hits_stand(p, id) || self.arrow_hits_frame(p, id))
        {
            return Ok(());
        }
        if matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        ) {
            return self.wind_charge_hit(p, hit);
        }
        // A wither skull's hit on a part or crystal goes through
        // `wither_skull_hit` below, as on any entity, and then explodes.
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && (self.hit_dragon_part(id).is_some() || id >= crate::game::dragon::CRYSTAL_IDS)
            && !matches!(
                p.kind,
                ProjectileKind::WitherSkull { .. } | ProjectileKind::DragonFireball
            )
        {
            let by_player = p.owner == Some(Who::Player);
            if p.arrow.is_some() {
                // AbstractArrow.onHitEntity: spent if the part or crystal took
                // it, else turned back (a perched dragon sets it alight first).
                let mut arrow = p.clone();
                let amount = self.shot_damage(
                    &mut arrow,
                    Some(if id >= crate::game::dragon::CRYSTAL_IDS {
                        "minecraft:end_crystal"
                    } else {
                        "minecraft:ender_dragon"
                    }),
                    Who::Mob(id),
                );
                let outcome = match self.hit_special(
                    id,
                    amount,
                    by_player,
                    self.projectile_damage_kind(p),
                    Some(p),
                ) {
                    crate::game::dragon::Hurt::Landed { .. } => EntityHit::Hurt,
                    crate::game::dragon::Hurt::Refused => EntityHit::Refused,
                    crate::game::dragon::Hurt::Shrugged => {
                        if let Some(a) = arrow.arrow.as_mut() {
                            a.ignite_for_seconds(1.0);
                        }
                        EntityHit::Refused
                    }
                };
                self.finish_arrow_hit(arrow, outcome);
                return Ok(());
            }
            let amount = match p.kind {
                ProjectileKind::SmallFireball => 5.0,
                ProjectileKind::LargeFireball { .. } => 6.0,
                ProjectileKind::IceBall => p.ice_ball_damage(),
                ProjectileKind::Thrown(t) => t.damage,
                _ => 0.0,
            };
            let kind = match p.kind {
                ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                    horizon_client::mobs::DamageKind::Fireball
                }
                _ => horizon_client::mobs::DamageKind::Thrown,
            };
            self.hit_special(id, amount, by_player, kind, Some(p));
            // ThrowableProjectile.onHit goes on after onHitEntity: a pearl
            // still takes its owner to where it broke (into the crystal's
            // blast), an egg still hatches, a snowball still breaks. A large
            // fireball still explodes (LargeFireball.onHit), whatever the
            // part or crystal made of its hit (both refuse fire), and the
            // blast takes the crystal.
            if !matches!(
                p.kind,
                ProjectileKind::EnderPearl
                    | ProjectileKind::Egg
                    | ProjectileKind::Snowball
                    | ProjectileKind::IceBall
                    | ProjectileKind::Thrown(_)
                    | ProjectileKind::LargeFireball { .. }
            ) {
                return Ok(());
            }
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && self.item_frames.iter().any(|f| f.id == id)
        {
            // AbstractArrow.onHitEntity on an item frame: spent when the
            // frame took the hit, turned back when a fixed one refused it.
            let (cause, creative) = self.projectile_source(p.owner, p.guest);
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                cause.is_some(),
            );
            let hurt = self.projectile_hurts_frame_from(id, cause, creative, damage_type);
            let outcome = if hurt {
                EntityHit::Hurt
            } else {
                EntityHit::Refused
            };
            self.finish_arrow_hit(p.clone(), outcome);
            return Ok(());
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && let Some(i) = self.carts.iter().position(|c| c.id == id)
        {
            // AbstractArrow.onHitEntity on a minecart.
            let mut arrow = p.clone();
            let victim_type = self.carts[i].kind.id().to_owned();
            let amount = self.shot_damage(&mut arrow, Some(&victim_type), Who::Mob(id));
            let burning = p.arrow.as_ref().is_some_and(|a| a.on_fire());
            let creative = p.owner == Some(Who::Player) && self.creative;
            let kind = self.carts[i].kind.id();
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                p.owner.is_some(),
            );
            let refused = self.vehicle_refuses_projectile(p, id, kind, damage_type);
            if !refused {
                self.arrow_hits_cart(
                    i, amount, p.velocity, burning, creative, p.owner, p.guest, p.id,
                );
            }
            self.finish_arrow_hit(
                arrow,
                if refused {
                    EntityHit::Refused
                } else {
                    EntityHit::Hurt
                },
            );
            return Ok(());
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && let Some(i) = self.boats.iter().position(|b| b.id == id)
        {
            // AbstractArrow.onHitEntity on a boat: VehicleEntity.hurtServer
            // takes the arrow's damage, and the arrow is spent.
            let mut arrow = p.clone();
            let victim_type = self.boats[i].entity_type();
            let amount = self.shot_damage(&mut arrow, Some(&victim_type), Who::Mob(id));
            let cause = crate::game::nonliving_hurt::projectile_by(p);
            let creative = self.causing_abilities(cause).0;
            let kind = self.boats[i].entity_type();
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                p.owner.is_some(),
            );
            let refused = self.vehicle_refuses_projectile(p, id, &kind, damage_type);
            if !refused {
                self.hurt_boat_by(i, amount, creative, cause);
            }
            self.finish_arrow_hit(
                arrow,
                if refused {
                    EntityHit::Refused
                } else {
                    EntityHit::Hurt
                },
            );
            return Ok(());
        }
        let atp = [at.x, at.y, at.z];
        // Projectile.onHit: the landing is heard, as the shooter's, even in
        // the turn of the player it hit.
        self.projectile_landed_by(p.id, p.owner, p.guest, atp);
        // Both fireballs keep the `fireball` damage kind. The scoped
        // projectile attack carries their actual class.
        let source_kind = self.projectile_damage_kind(p);
        let attacker_species = match p.owner {
            Some(Who::Mob(id)) => self.mobs.iter().find(|m| m.id == id).map(|m| m.species()),
            _ => None,
        };
        // `SulfurCube.hurtServer`: a direct hit by a burning `AbstractArrow`
        // (an arrow or a thrown trident on fire) lights an explosive cube
        // inside the hurt, without making the damage type fire. The flag
        // reads the projectile's own on-fire state and its arrow state.
        let direct_on_fire = matches!(
            p.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. }
        ) && (p.on_fire() || p.arrow.as_ref().is_some_and(|a| a.on_fire()));
        let source = Damage {
            kind: source_kind,
            attacker: p
                .owner
                .filter(|who| *who == Who::Player || attacker_species.is_some()),
            from: Some([p.previous.x, p.previous.y, p.previous.z]),
            attacker_species,
            direct: true,
            direct_on_fire,
        };
        let aim = self.attacker_aim(source.attacker);
        match (&p.kind, hit) {
            // ThrownTrident.onHitEntity: 8 damage (Impaling on aquatic mobs),
            // dealt whether or not the hurt lands, then it bounces off.
            (ProjectileKind::Trident { .. }, Hit::Entity { who, .. }) => {
                let mut trident = p.clone();
                let victim = match who {
                    Who::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.kind.id.clone()),
                    Who::Player => Some("minecraft:player".to_owned()),
                };
                let amount = self.shot_damage(&mut trident, victim.as_deref(), who);
                let hurt = match who {
                    Who::Player => self.attack_hits_player(
                        amount,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:trident",
                    ),
                    Who::Mob(id) => self.damage_projectile_with_weapon(p, id, amount, source, aim),
                };
                let outcome = if hurt {
                    self.shot_post_attack(p, who, "minecraft:trident", "minecraft:trident");
                    // `ThrownTrident.onHitEntity`'s attacker loop on the
                    // trident item, thrower a mob or gone or not. Stock
                    // Fire Aspect refuses for an owned trident (it needs
                    // a direct source); a datapack effect without that
                    // requirement applies, and an ownerless trident's
                    // source is direct (the trident is its own causing
                    // entity), so Fire Aspect applies there too.
                    if let Some(stack) = p.arrow.as_ref().map(|a| a.pickup_item.clone()) {
                        self.item_post_attack(
                            &stack,
                            who,
                            p.owner,
                            "minecraft:trident",
                            "minecraft:trident",
                            p.owner == Some(Who::Player) && p.guest.is_none(),
                        );
                    }
                    EntityHit::Hurt
                } else {
                    EntityHit::Refused
                };
                self.finish_arrow_hit(trident, outcome);
            }
            // AbstractArrow.onHitBlock plays its sound itself (ArrowEvent).
            (ProjectileKind::Trident { .. }, Hit::Block { .. }) => {}
            // AbstractArrow.onHitEntity on a ghast's fireball or a wind charge:
            // `hurtOrSimulate` fails (`AbstractHurtingProjectile.hurtServer` is
            // false; the projectile turned in `Projectile.onHit`, which already
            // ran), so the arrow takes `deflect(REVERSE, 0.2)` instead of vanishing.
            (
                ProjectileKind::Arrow { .. },
                Hit::Entity {
                    who: Who::Mob(id), ..
                },
            ) if pickable_projectile_hit(id).is_some() => {
                let mut arrow = p.clone();
                arrow.arrow_damage();
                self.finish_arrow_hit(arrow, EntityHit::Refused);
            }
            (ProjectileKind::Arrow { .. }, Hit::Entity { who, .. }) => {
                self.land_arrow_on_entity(p, who, source, aim)?;
            }
            // AbstractArrow.onHitBlock plays its sound itself (ArrowEvent).
            (ProjectileKind::Arrow { .. }, Hit::Block { .. }) => {}
            (ProjectileKind::Snowball, hit) => {
                // Snowball.getDamage: 3 to blazes, 0 otherwise.
                let blaze = matches!(hit, Hit::Entity { who: Who::Mob(id), .. }
                    if self.mobs.iter().any(|m| m.id == id && m.species() == Species::Blaze));
                let amount = if blaze { 3.0 } else { 0.0 };
                self.ball_hit_entity(p, hit, "minecraft:snowball", amount, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            // IceBall.getDamage: ceil(speed * 1.3).
            (ProjectileKind::IceBall, hit) => {
                let amount = p.ice_ball_damage();
                self.ball_hit_entity(p, hit, "minecraft:ice_ball", amount, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
                // ThrowableBallProjectile.onHit after onHitEntity: the break sound.
                let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
                self.audio
                    .play("minecraft:entity.ice_ball.break", Some(atp), 0.5, pitch);
            }
            // a mod's copy of Snowball: its damage to anything it hits.
            (ProjectileKind::Thrown(t), hit) => {
                self.ball_hit_entity(p, hit, t.id, t.damage, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            (ProjectileKind::Egg, hit) => {
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.mob_hits_player(
                        0.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:thrown",
                    );
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    let hurt = m.damage_projectile(
                        crate::game::entity::damage_level_of!(self, scoped),
                        0.0,
                        source,
                        aim,
                        [p.velocity.x, p.velocity.z],
                    );
                    self.settle_creaking_hurt(id);
                    if hurt {
                        self.thrown_hurt_mob(p, id, "minecraft:egg", 0.0);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    // ThrownEgg.onHitEntity: the same 0 damage.
                    self.hurt_vehicle(p, id, 0.0);
                }
                // ThrownEgg.onHit: 1/8 chance of a chick, 1/32 of four, both
                // rolls on the egg's own random (`this.random`), not the level's.
                let mut egg_random = p.random.0.clone();
                if egg_random.next_int_bound(8).unwrap_or(1) == 0 {
                    let n = if egg_random.next_int_bound(32).unwrap_or(1) == 0 {
                        4
                    } else {
                        1
                    };
                    for _ in 0..n {
                        // EntityType.create(TRIGGERED): never persistent.
                        // ThrownEgg.onHit snaps the chick to the egg's own
                        // yaw (`snapTo(pos, getYRot(), 0)`), so it faces the
                        // way the egg flew, with no level-random yaw draw.
                        let Some(mut c) = self.create_mob_reason(
                            "minecraft:chicken",
                            atp,
                            false,
                            SpawnSite::Raw,
                            Some(p.yaw),
                        ) else {
                            continue;
                        };
                        (c.extra.age, c.extra.variant) = (-24000, p.egg_variant.unwrap_or(0));
                        // fudgePositionAfterSizeChange(ZERO_SIZED_DIMENSIONS): the
                        // chick's centre moves to free space within a chick-sized
                        // box around the hit; with none, this chick and the rest
                        // are not added.
                        let world = self.mob_world_base(&[]);
                        let fits = c.fudge_position_after_size_change(&world, 0.0, 0.0);
                        if !fits {
                            self.discard_unjoined_mob::<()>(c.id);
                            break;
                        }
                        self.insert_spawned_mob(c);
                    }
                }
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            (ProjectileKind::EnderPearl, hit) => {
                self.land_ender_pearl(p, hit, pearl_impact, source, aim);
            }
            (ProjectileKind::SmallFireball, hit) => match hit {
                Hit::Entity { who, .. } => match who {
                    Who::Player => {
                        // SmallFireball.onHitEntity: remember the fire, ignite,
                        // and restore it when the hurt is refused (a raised shield).
                        let remaining = self.player.as_ref().map(|p| p.fire_ticks);
                        if let Some(p) = self.player.as_mut() {
                            p.ignite_for_ticks(100)?;
                        }
                        let hurt = self.attack_hits_player(
                            5.0,
                            [p.previous.x, p.previous.y, p.previous.z],
                            // `DamageSources.fireball`: unattributed without an owner.
                            damage_type(DamageKind::Fireball, p.owner.is_some()),
                        );
                        if !hurt
                            && let Some(remaining) = remaining
                            && let Some(pl) = self.player.as_mut()
                        {
                            pl.set_remaining_fire_ticks(remaining);
                        }
                    }
                    Who::Mob(id) => {
                        let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                            let remaining = m.fire_ticks;
                            if !m.kind.flags.fire_immune {
                                m.ignite_for_ticks(100);
                            }
                            let hurt = m.damage_projectile(
                                crate::game::entity::damage_level_of!(self, scoped),
                                5.0,
                                source,
                                aim,
                                [p.velocity.x, p.velocity.z],
                            );
                            if !hurt {
                                m.fire_ticks = remaining;
                            }
                            hurt
                        });
                        self.settle_creaking_hurt(id);
                        if hurt {
                            self.player_hurt_mob(p, id);
                            self.shot_post_attack(
                                p,
                                who,
                                "minecraft:small_fireball",
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        } else if !self.mobs.iter().any(|m| m.id == id) {
                            // SmallFireball.onHitEntity: 5 damage to a boat or minecart.
                            self.hurt_vehicle(p, id, 5.0);
                        }
                    }
                },
                Hit::Block { pos, face, .. } => {
                    // SmallFireball.onHitBlock: a mob's only with mobGriefing
                    // (NeoForge: `canEntityGrief` for the owner);
                    // BaseFireBlock.getState placed with updates (the fire
                    // ticks, ages and goes out where it can't stay).
                    let fire = [pos[0] + face[0], pos[1] + face[1], pos[2] + face[2]];
                    let may = match p.owner {
                        Some(Who::Mob(owner)) => self.can_entity_grief(Some(owner)),
                        _ => true,
                    };
                    if may
                        && self
                            .res
                            .facts()
                            .is_air(self.world.block(fire[0], fire[1], fire[2]))
                    {
                        let at = BlockPos::new(fire[0], fire[1], fire[2]);
                        let state =
                            self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, at));
                        self.level_set(fire, state)?;
                    }
                }
                Hit::None => {}
            },
            (ProjectileKind::LargeFireball { power }, hit) => {
                // Fireball explosions are caused by the shooter. A direct hit
                // on the player takes `projectile_owner`, so read the owner
                // from the fireball.
                let owner = match p.owner {
                    Some(Who::Mob(id)) => Some(id),
                    _ => None,
                };
                if let Hit::Entity { who, .. } = hit {
                    match who {
                        Who::Player => {
                            self.attack_hits_player(
                                6.0,
                                [p.previous.x, p.previous.y, p.previous.z],
                                // `DamageSources.fireball`: unattributed without an owner.
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        }
                        Who::Mob(id) => {
                            let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                                m.damage_projectile(
                                    crate::game::entity::damage_level_of!(self, scoped),
                                    6.0,
                                    source,
                                    aim,
                                    [p.velocity.x, p.velocity.z],
                                )
                            });
                            self.settle_creaking_hurt(id);
                            if hurt {
                                self.player_hurt_mob(p, id);
                                self.settle_direct_kill(id)?;
                            }
                            self.direct_hit_breaks(p, id, 6.0, source_kind);
                            self.shot_post_attack(
                                p,
                                who,
                                "minecraft:fireball",
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        }
                    }
                }
                self.combat.explosion_owner = owner;
                self.combat.explosion_in_water = p.touching_water;
                // The blast's source names the owner, so a dragon it kills
                // remembers the player who shot it.
                self.set_blast_by_player(p.owner == Some(Who::Player));
                // LargeFireball.onHit: the fire follows
                // `EventHooks.canEntityGrief(level, getOwner())`, so a mod's
                // answer for whoever owns the fireball decides: the ghast that
                // shot it, or the player who sent it back.
                let fire = self.large_fireball_fire(p.owner, p.guest);
                self.combat.explosion_direct = Some(p.id);
                // The ghast that shot it, or the player who sent it back,
                // hears from the blast's vibration (`VibrationInfo`).
                let event = self.projectile_blast_event(p.id, p.owner, p.guest);
                let result = self.explode_mob(
                    atp,
                    *power as f32,
                    fire,
                    crate::game::explosion::ExplosionSource::default()
                        .with_silence(self.entity_silent(p.id))
                        .with_entity(p.id, "minecraft:fireball")
                        .with_event(event),
                );
                self.combat.explosion_direct = None;
                self.set_blast_by_player(false);
                self.combat.explosion_owner = None;
                self.combat.explosion_in_water = false;
                result?;
            }
            // AbstractThrownPotion.onHit, then onHitAsPotion from the stack it
            // flies as: the splash happens where the hit was, a lingering
            // potion's cloud sits at the mob it hit (ThrownLingeringPotion),
            // and the potion that lands names the hurt it deals.
            (kind @ (ProjectileKind::Potion(..) | ProjectileKind::ExperienceBottle), hit) => {
                // A bottle flies as the bottle item (`getDefaultItem`).
                let bottle;
                let stack = match kind {
                    ProjectileKind::Potion(stack, _) => stack,
                    _ => {
                        bottle = Box::new(ItemStack::new("minecraft:experience_bottle", 1));
                        &bottle
                    }
                };
                let block = match hit {
                    Hit::Block { pos, face, .. } => Some((
                        pos,
                        Direction::approximate_nearest(Vec3::new(
                            f64::from(face[0]),
                            f64::from(face[1]),
                            f64::from(face[2]),
                        )),
                    )),
                    _ => None,
                };
                let mob = match hit {
                    Hit::Entity {
                        who: Who::Player, ..
                    } => self.player.as_ref().map(|pv| pv.position),
                    Hit::Entity {
                        who: Who::Mob(id), ..
                    } => self.mobs.iter().find(|m| m.id == id).map(|m| m.position),
                    _ => None,
                };
                let owner = self.potion_owner(p.owner, p.guest);
                let item = stack.item.to_string();
                self.splash(
                    stack,
                    at,
                    mob,
                    block,
                    p.age,
                    &owner,
                    self.entity_silent(p.id),
                    p.velocity,
                );
                if stack.item.as_ref() != "minecraft:experience_bottle" {
                    self.native_potion_splash(&item, [at.x, at.y, at.z]);
                }
            }
            // LlamaSpit.onHitEntity hurts only when the owner is a LivingEntity.
            (ProjectileKind::LlamaSpit, Hit::Entity { .. }) if p.owner.is_none() => {}
            (ProjectileKind::LlamaSpit, Hit::Entity { who, .. }) => match who {
                Who::Player => {
                    self.attack_hits_player(
                        1.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:spit",
                    );
                }
                Who::Mob(id) => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                        let hurt = m.damage_projectile(
                            crate::game::entity::damage_level_of!(self, scoped),
                            1.0,
                            source,
                            aim,
                            [p.velocity.x, p.velocity.z],
                        );
                        self.settle_creaking_hurt(id);
                        if hurt {
                            self.shot_post_attack(p, who, "minecraft:llama_spit", "minecraft:spit");
                        }
                    }
                }
            },
            // ShulkerBullet.onHitEntity: 4 damage, then levitation for 10 s.
            (ProjectileKind::ShulkerBullet { .. }, Hit::Entity { who, .. }) => match who {
                Who::Player => {
                    // Only a hit that hurt (`wasHurt`) brings the levitation.
                    if self.attack_hits_player(
                        4.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:mob_projectile",
                    ) {
                        self.give_player_effect("minecraft:levitation", 200, 0);
                    }
                }
                Who::Mob(id) => {
                    let hurt = if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                        let hurt = m.damage_projectile(
                            crate::game::entity::damage_level_of!(self, scoped),
                            4.0,
                            source,
                            aim,
                            [p.velocity.x, p.velocity.z],
                        );
                        if hurt {
                            // Shulker.hurtServer: a shulker hit by a bullet.
                            horizon_client::mobs::shulker::hit_by_bullet(m);
                        }
                        hurt
                    } else {
                        false
                    };
                    self.settle_creaking_hurt(id);
                    if hurt {
                        // The hurt's teleport (`teleportSomewhere`,
                        // `hitByShulkerBullet`) comes before the levitation.
                        self.settle_hurt_teleports()?;
                        self.shot_post_attack(
                            p,
                            who,
                            "minecraft:shulker_bullet",
                            "minecraft:mob_projectile",
                        );
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            m.add_effect("minecraft:levitation", 200, 0);
                        }
                    }
                }
            },
            // DragonFireball.onHit (its own owner's hit never gets here): the
            // dragon's breath where it burst.
            (ProjectileKind::DragonFireball, _) => self.dragon_fireball_on_hit(at),
            (ProjectileKind::WitherSkull { .. }, hit) => {
                let who = match hit {
                    Hit::Entity { who, .. } => Some(who),
                    _ => None,
                };
                self.wither_skull_hit(p, who, atp)?;
            }
            // ShulkerBullet.onHitBlock: `ServerLevel.sendParticles(EXPLOSION, x, y, z,
            // 2, 0.2, 0.2, 0.2, 0)` reaches the players, then the hit sound.
            (ProjectileKind::ShulkerBullet { .. }, Hit::Block { .. }) => {
                let options = horizon_client::particles::ParticleOptions::simple(
                    horizon_client::particles::ParticleType::Explosion,
                );
                self.particles
                    .send_particles(&options, atp, [0.2; 3], 0.0, 2);
                self.lan_send_particles(crate::game::lan_particles::QueuedParticle {
                    dimension: self.dim.id(),
                    options: options.into(),
                    state: None,
                    at: atp,
                    spread: [0.2; 3],
                    speed: [0.0; 3],
                    count: 2,
                    randomization: 0,
                    force: false,
                });
                self.audio
                    .play("minecraft:entity.shulker_bullet.hit", Some(atp), 1.0, 1.0);
            }
            _ => {}
        }
        Ok(())
    }

    fn land_arrow_on_entity(
        &mut self,
        p: &Projectile,
        who: Who,
        source: Damage,
        aim: Option<Aim>,
    ) -> Result<()> {
        let mut arrow = p.clone();
        let victim = match who {
            Who::Player => Some("minecraft:player".to_owned()),
            Who::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.kind.id.clone()),
        };
        let amount = self.shot_damage(&mut arrow, victim.as_deref(), who);
        let player_fire = self.player.as_ref().map(|pl| pl.fire_ticks);
        // AbstractArrow.onHitEntity saves the fire, ignites, then puts
        // it back when hurtOrSimulate fails and the target still takes
        // a projectile's side effects.
        let mob_fire = match who {
            Who::Mob(id) => self.mobs.iter().find(|m| m.id == id).map(|m| m.fire_ticks),
            Who::Player => None,
        };
        let mut dodged = false;
        // AbstractArrow.onHitEntity: a burning arrow sets its target alight.
        if p.arrow.as_ref().is_some_and(|a| a.on_fire()) {
            self.handle_mob_events(vec![MobEvent::Ignite(who, 5)])?;
        }
        let hurt = match who {
            Who::Player => {
                let hurt = self.arrow_hits_player(amount, p);
                // AbstractArrow.onHitEntity: a hit that hurt leaves a
                // non-piercing arrow stuck in the body.
                if hurt && p.arrow.as_ref().is_some_and(|a| (a.pierce as i8) <= 0) {
                    self.combat.stuck.add_arrow();
                }
                hurt
            }
            Who::Mob(id) => {
                let hurt = self.damage_projectile_with_weapon(p, id, amount, source, aim);
                // AbstractArrow.onHitEntity: a hit that hurt leaves a
                // non-piercing arrow stuck in the body, as it does a
                // player's.
                if hurt
                    && p.arrow.as_ref().is_some_and(|a| (a.pierce as i8) <= 0)
                    && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    m.extra.stuck.add_arrow();
                }
                dodged = !hurt
                    && self.mobs.iter().find(|m| m.id == id).is_some_and(|m| {
                        m.species() == Species::Enderman
                            && horizon_client::mobs::enderman::dodges(m, &source)
                    });
                if p.owner == Some(Who::Player) {
                    self.remember_mob_player_credit(id);
                    if hurt
                        && let Some(m) = self.mobs.iter().find(|m| m.id == id)
                        && m.hurt_tail_ran
                    {
                        // LivingEntity.hurtServer: PLAYER_HURT_ENTITY.
                        let victim = self.mob_entity(m);
                        let spectral = p
                            .arrow
                            .as_ref()
                            .is_some_and(|a| &*a.pickup_item.item == "minecraft:spectral_arrow");
                        let kind = if spectral {
                            "minecraft:spectral_arrow"
                        } else {
                            "minecraft:arrow"
                        };
                        let direct =
                            self.projectile_view(kind, p.position, |g| g.projectile_nbt(p));
                        self.player_hit(&victim, "minecraft:arrow", Some(direct), amount);
                    }
                    // AbstractArrow.onHitEntity: a piercing arrow adds what it
                    // killed to its list and passes the whole list on every
                    // hurt; any other arrow passes its victim on a kill.
                    if hurt && let Some(m) = self.mobs.iter().find(|m| m.id == id) {
                        let killed = !m.alive();
                        let victim = self.mob_entity(m);
                        let weapon = p.arrow.as_ref().and_then(|a| a.fired_from_weapon.as_ref());
                        match arrow
                            .arrow
                            .as_mut()
                            .and_then(|a| a.pierced_and_killed.as_mut())
                        {
                            Some(list) => {
                                if killed {
                                    list.push(victim);
                                }
                                let victims = list.clone();
                                self.trigger_killed_by_arrow(&victims, weapon);
                            }
                            None if killed => self.trigger_killed_by_arrow(&[victim], weapon),
                            None => {}
                        }
                    }
                }
                hurt
            }
        };
        // doKnockback: Punch pushes along the flight, less the target's
        // knockback resistance.
        let flight = (p.velocity.x * p.velocity.x + p.velocity.z * p.velocity.z).sqrt();
        let resistance = match who {
            Who::Player => self
                .player
                .as_mut()
                .and_then(|pl| pl.attribute("minecraft:knockback_resistance").ok())
                .unwrap_or(0.0),
            Who::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map_or(0.0, |m| m.knockback_resistance()),
        };
        let knockback = if !hurt {
            0.0
        } else if let Some(weapon) = p.arrow.as_ref().and_then(|a| a.fired_from_weapon.as_ref()) {
            let victim = match who {
                Who::Player => Some("minecraft:player"),
                Who::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.kind.id.as_str()),
            };
            let owner = match p.owner {
                Some(Who::Player) => Some("minecraft:player"),
                Some(Who::Mob(id)) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.kind.id.as_str()),
                None => None,
            };
            let arrow_type = if p
                .arrow
                .as_ref()
                .is_some_and(|a| &*a.pickup_item.item == "minecraft:spectral_arrow")
            {
                "minecraft:spectral_arrow"
            } else {
                "minecraft:arrow"
            };
            // `Enchantment.damageContext`: ORIGIN is the victim's position.
            let origin = match who {
                Who::Player => self
                    .player
                    .as_ref()
                    .map(|p| [p.position.x, p.position.y, p.position.z]),
                Who::Mob(id) => self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| [m.position.x, m.position.y, m.position.z]),
            };
            let place = self.hit_place(origin);
            let ctx = horizon_client::enchant::EffectContext {
                this: victim,
                origin,
                place: Some(&place),
                attacker: owner,
                direct_attacker: Some(arrow_type),
                damage_type: Some("minecraft:arrow"),
                items: Some(world_items!(self)),
                ..Default::default()
            };
            world_stations!(self).enchantments.modify_value(
                Some(weapon),
                "minecraft:knockback",
                &ctx,
                &mut self.world.random,
                0.0,
            )
        } else {
            p.bonus.punch as f32
        };
        let push = f64::from(knockback) * 0.6 * (1.0 - resistance).max(0.0);
        if hurt && push > 0.0 && flight > 1e-6 {
            let k = push / flight;
            self.handle_mob_events(vec![MobEvent::Push {
                target: who,
                velocity: [p.velocity.x * k, 0.1, p.velocity.z * k],
            }])?;
        }
        if hurt {
            let spectral = p
                .arrow
                .as_ref()
                .is_some_and(|a| &*a.pickup_item.item == "minecraft:spectral_arrow");
            let direct = if spectral {
                "minecraft:spectral_arrow"
            } else {
                "minecraft:arrow"
            };
            self.shot_post_attack(p, who, direct, "minecraft:arrow");
            self.arrow_post_hurt_effects(p, who);
        }
        match (hurt, who) {
            (true, _) => self.finish_arrow_hit(arrow, EntityHit::Hurt),
            // What the player took no damage from (a raised shield)
            // keeps its fire as it was and turns the arrow back.
            (false, Who::Player) => {
                if let (Some(pl), Some(ticks)) = (self.player.as_mut(), player_fire) {
                    pl.set_remaining_fire_ticks(ticks);
                }
                self.finish_arrow_hit(arrow, EntityHit::Refused);
            }
            // EnderMan.hurtServer teleported away: the arrow flies on.
            (false, Who::Mob(_)) if dodged => {
                self.finish_arrow_hit(arrow, arrow_miss(true));
            }
            // hurtOrSimulate returned false and
            // projectileReceivesSideEffectsOnHit(false) is the default
            // (Shulker.hurtServer on a closed shell, invulnerability).
            // The fire the arrow just set goes back, then
            // deflect(REVERSE, entity, owner, false, 0.2). The hit
            // sound plays only when the hurt lands.
            (false, Who::Mob(id)) => {
                if let (Some(m), Some(ticks)) =
                    (self.mobs.iter_mut().find(|m| m.id == id), mob_fire)
                {
                    m.fire_ticks = ticks;
                }
                self.finish_arrow_hit(arrow, arrow_miss(false));
            }
        }

        Ok(())
    }
    fn land_ender_pearl(
        &mut self,
        p: &Projectile,
        hit: Hit,
        mut pearl_impact: Option<crate::game::native_projectiles::PearlImpact>,
        source: Damage,
        aim: Option<Aim>,
    ) {
        // ThrownEnderpearl.onHit: 32 PORTAL particles at the impact,
        // drawn from the pearl's own random before the teleport. The
        // server's addParticle sends nothing: each client draws its own
        // burst where the pearl lands there (`remote_projectile_tick`).
        let mut random = p.random.0.clone();
        let portal = horizon_client::particles::ParticleOptions::simple(
            horizon_client::particles::ParticleType::Portal,
        );
        let sparks = crate::game::remote_projectiles::ender_pearl_sparks(p.position, &mut random);
        for (at, v) in sparks {
            self.particles.add(&portal, at, v);
        }
        if let Hit::Entity {
            who: Who::Player, ..
        } = hit
        {
            self.pearl_player_contact(p, false);
        } else if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && let Some(conn) = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.find_entity(id as i32, |_| true))
                .map(|g| g.conn)
        {
            if self.lan_acting == Some(conn) {
                self.pearl_player_contact(p, false);
            } else {
                let attack = self.current_attack();
                let team = self.player_team().cloned();
                self.guest_hit_by(conn, |g| {
                    let refused = p.owner == Some(Who::Player)
                        && !g.player_may_harm(g.player_team(), team.as_ref());
                    g.with_attack(attack, |g| g.pearl_player_contact(p, refused))
                });
            }
        } else if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            let hurt = m.damage_projectile(
                crate::game::entity::damage_level_of!(self, scoped),
                0.0,
                source,
                aim,
                [p.velocity.x, p.velocity.z],
            );
            self.settle_creaking_hurt(id);
            if hurt {
                self.thrown_hurt_mob(p, id, "minecraft:ender_pearl", 0.0);
            }
        } else if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
        {
            // ThrownEnderpearl.onHitEntity: the same 0 damage.
            self.hurt_vehicle(p, id, 0.0);
        }
        // To where the pearl started its last tick (oldPosition).
        let mut to = p.previous;
        let mut damage = 5.0;
        let mut cancel = false;
        // EntityTeleportEvent.EnderPearl: a server player's pearl.
        if p.owner == Some(Who::Player)
            && let Some(from) = self.player.as_ref().map(|pl| pl.position)
            && let Some(owner) = self.native_acting_player().map(|player| player.entity())
        {
            let dimension = self.dim;
            let target;
            (target, damage, cancel) = if let Some(impact) = pearl_impact.take() {
                self.pearl_teleport_event(owner, impact, from, to, damage)
            } else {
                self.native_pearl_teleport(owner, p.id, from, to, damage, hit)
            };
            cancel |= self.dim != dimension
                || self.player.as_ref().is_none_or(|pl| pl.position != from)
                || self.native_acting_player().map(|player| player.entity()) != Some(owner);
            // A target that is not a number keeps the pearl's.
            if target.iter().all(|v| v.is_finite()) {
                to = Vec3::new(target[0], target[1], target[2]);
            }
        }
        // ThrownEnderpearl.isAllowedToTeleportOwner: an owner who is
        // dead or asleep cannot take the pearl, so it is discarded
        // where it lands (no teleport and no 5 damage).
        let taken = self.player.as_ref().is_some_and(|pl| {
            horizon_client::projectiles::owner_can_take_pearl(
                !pl.health.dead_or_dying(),
                self.sleeping.is_some(),
            )
        });
        if p.owner == Some(Who::Player) && taken && !cancel {
            // ThrownEnderpearl: 5% endermite where the player was
            // (when monsters spawn), teleport, 5 damage. The roll is
            // the pearl's own random after the particle burst above
            // (`this.random.nextFloat()`), not the level's.
            if random.next_float() < 0.05
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS)
                && self.ui.difficulty != 0
                && let Some(pl) = self.player.as_ref()
            {
                let from = pl.position;
                // ThrownEnderpearl snaps the mite to its owner:
                // `snapTo(owner pos, owner yRot, owner xRot)`.
                if let Some(mut mite) = self.create_mob_reason(
                    "minecraft:endermite",
                    [from.x, from.y, from.z],
                    false,
                    SpawnSite::Raw,
                    Some(self.yaw),
                ) {
                    mite.head_pitch = self.pitch.clamp(-90.0, 90.0);
                    mite.previous_head_pitch = mite.head_pitch;
                    self.insert_spawned_mob(mite);
                }
            }
            // ThrownEnderpearl: a pearl still on its own portal
            // cooldown leaves it on its owner
            // (`owner.setPortalCooldown()`, the player's delay).
            let pearl_on_cooldown = self.pearl_portal_cooldown(p.id) > 0;
            if pearl_on_cooldown {
                // A pearl lands in the level tick, outside any guest
                // turn, where `portals.player` is only the transit
                // copy guest turns swap in and out: write the
                // owner's stored slot (the one the server travel
                // pass reads) and the transit copy too, so the
                // cooldown is there whichever side reads it next.
                // The paired turn swaps restore the transit copy,
                // so no other guest keeps it. Without a hosted
                // owner (a dedicated or local game) the transit
                // copy is the player's own.
                let own_id = self.own_entity_id();
                if let Some(host) = self.lan.as_mut()
                    && let Some(conn) = host
                        .hub
                        .guests
                        .iter()
                        .find(|g| {
                            (own_id != 0 && g.entity_id == own_id)
                                || host.hub.singleplayer_owner.is_some_and(|o| o == g.uuid)
                        })
                        .map(|g| g.conn)
                {
                    host.play.entry(conn).or_default().portal.cooldown = 10;
                }
                self.portals.player.cooldown = 10;
            }
            self.pearl_takes_owner(to, damage);
        }
        if let Some(Who::Mob(id)) = p.owner {
            self.mob_pearl_teleport(p, id, hit, pearl_impact);
        }
    }
}
