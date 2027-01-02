//! Recorded projectile weapons and the death-loot producer.
use super::*;

impl Game<'_> {
    /// `DamageSources.arrow` / `trident`: type and tags follow the actual projectile.
    pub(in crate::game) fn projectile_damage_kind(&self, shot: &Projectile) -> DamageKind {
        match shot.kind {
            ProjectileKind::Arrow { .. } => DamageKind::Arrow,
            ProjectileKind::Trident { .. } => DamageKind::Trident,
            ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                DamageKind::Fireball
            }
            _ => DamageKind::Thrown,
        }
    }
    pub(in crate::game) fn projectile_attack(&self, shot: &Projectile) -> Attack {
        let mut attack = match shot.owner {
            Some(Who::Player) => self
                .thrower_entity_id(shot.guest)
                .map_or_else(Attack::default, |entity| self.attack_of(entity)),
            Some(Who::Mob(entity)) => self.attack_of(entity as i32),
            None => Attack::default(),
        };
        Self::set_projectile_attack(&mut attack, shot);
        attack
    }
    /// [`Attack::direct_nbt`] of the projectile `shot`: its compound while a
    /// criterion or a loot table may test `nbt`.
    pub(in crate::game) fn projectile_attack_nbt(
        &mut self,
        shot: &Projectile,
    ) -> Option<std::sync::Arc<horizon_core::nbt::Tag>> {
        self.predicate_nbt(|g| g.projectile_nbt(shot))
            .map(std::sync::Arc::new)
    }
    /// The actual direct projectile's family and saved weapon, also for explicit damage sources.
    pub(in crate::game) fn set_projectile_attack(attack: &mut Attack, shot: &Projectile) {
        attack.projectile = Some(shot.id as i32);
        attack.projectile_entity = Some((
            shot.entity_type(),
            [shot.position.x, shot.position.y, shot.position.z],
        ));
        // `AbstractThrownPotion` answers from its position instead.
        attack.projectile_motion = (!matches!(shot.kind, ProjectileKind::Potion(..)))
            .then_some([shot.velocity.x, shot.velocity.z]);
        attack.projectile_is_large_fireball =
            matches!(shot.kind, ProjectileKind::LargeFireball { .. });
        attack.projectile_is_potion = matches!(shot.kind, ProjectileKind::Potion(..));
        attack.projectile_is_arrow = matches!(
            shot.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. }
        );
        // `ThrowableBallProjectile.getWeaponItem`: the ball itself. Eggs and pearls have none.
        let ball = matches!(
            shot.kind,
            ProjectileKind::Snowball | ProjectileKind::IceBall | ProjectileKind::Thrown(_)
        )
        .then(|| shot.thrown_stack())
        .flatten();
        let weapon = ball.as_ref().or_else(|| {
            let arrow = shot.arrow.as_ref()?;
            if matches!(shot.kind, ProjectileKind::Trident { .. }) {
                Some(&arrow.pickup_item)
            } else {
                arrow.fired_from_weapon.as_ref()
            }
        });
        attack.projectile_weapon_item = weapon.map(|stack| stack.item.clone());
        Self::set_projectile_weapon(attack, weapon);
    }
    /// Only listeners need a saved weapon copy; physical family classification never does.
    pub(in crate::game) fn set_projectile_weapon(attack: &mut Attack, weapon: Option<&ItemStack>) {
        if mod_api::__private::listened(mod_api::HookId::LivingIncomingDamage)
            || crate::game::native_hooks::death_listened()
            || mod_api::__private::listened(mod_api::HookId::LootDrops)
        {
            attack.projectile_weapon = weapon.cloned();
        }
    }
    /// Commit the weapon only after hurtServer committed this projectile's source.
    pub(in crate::game) fn damage_projectile_with_weapon(
        &mut self,
        projectile: &Projectile,
        id: u32,
        amount: f32,
        source: Damage,
        aim: Option<horizon_client::mobs::Aim>,
    ) -> bool {
        if self.combat.attack().projectile != Some(projectile.id as i32) {
            let mut attack = self.projectile_attack(projectile);
            attack.direct_nbt = self.projectile_attack_nbt(projectile);
            return self.with_attack(attack, |game| {
                game.damage_projectile_with_weapon(projectile, id, amount, source, aim)
            });
        }
        let hurt = self
            .mobs
            .iter_mut()
            .find(|mob| mob.id == id)
            .is_some_and(|mob| {
                mob.damage_projectile(
                    crate::game::entity::damage_level_of!(self, scoped),
                    amount,
                    source,
                    aim,
                    [projectile.velocity.x, projectile.velocity.z],
                )
            });
        // The hurt's own sounds and events (a primed sulfur cube's
        // `entity.tnt.primed` and `PRIME_FUSE`) go out now, inside the
        // hurt, before the caller's post-hurt effects and the projectile's
        // hit sound — not at the mob tick's deferred outbox drain. This is
        // unconditional on `hurt`: a cube with a block primes and is only
        // knocked about, so its hurt answers false with the priming queued.
        if let Some(index) = self.mobs.iter().position(|mob| mob.id == id)
            && !self.mobs[index].outbox.is_empty()
        {
            let events = std::mem::take(&mut self.mobs[index].outbox);
            let _ = self.handle_mob_events(events);
        }
        self.settle_creaking_hurt(id);
        hurt
    }
    /// What an arrow or a thrown trident hits an entity of type `victim`
    /// for (`AbstractArrow.onHitEntity`, `ThrownTrident.onHitEntity`): a
    /// trident's 8 through `EnchantmentHelper.modifyDamage` of the trident
    /// (Impaling's `minecraft:damage` on `#sensitive_to_impaling`).
    pub(in crate::game) fn shot_damage(
        &mut self,
        shot: &mut Projectile,
        victim: Option<&str>,
        who: Who,
    ) -> f32 {
        let trident = matches!(shot.kind, ProjectileKind::Trident { .. });
        let base = match shot.kind {
            ProjectileKind::Arrow { base_damage, .. } => base_damage as f32,
            _ => 8.0,
        };
        let weapon = shot.arrow.as_ref().and_then(|a| {
            if trident {
                Some(&a.pickup_item)
            } else {
                a.fired_from_weapon.as_ref()
            }
        });
        let Some(weapon) = weapon else {
            return if trident {
                base
            } else {
                shot.arrow_damage() + shot.bonus.damage
            };
        };
        let attacker_kind = match shot.owner {
            Some(Who::Player) => Some("minecraft:player".to_owned()),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.kind.id.clone()),
            None => None,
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
        let ctx = horizon_client::enchant::EffectContext {
            this: victim,
            origin,
            attacker: attacker_kind.as_deref(),
            direct_attacker: Some(if trident {
                "minecraft:trident"
            } else if shot.is_spectral_arrow() {
                "minecraft:spectral_arrow"
            } else {
                "minecraft:arrow"
            }),
            damage_type: Some(if trident {
                "minecraft:trident"
            } else {
                "minecraft:arrow"
            }),
            ..Default::default()
        };
        let player = self.own_entity_id() as u32;
        let attacker = shot.owner.map(|owner| match owner {
            Who::Player => self
                .combat
                .enchantment_projectile_attacker
                .or_else(|| self.player_attacker(shot.guest).map(|s| s.0))
                .unwrap_or(player),
            Who::Mob(id) => id,
        });
        let victim = match who {
            Who::Player => player,
            Who::Mob(id) => id,
        };
        let victim = if let Some(dragon) = self.dragon_part_owner_id(victim) {
            dragon
        } else if victim >= crate::game::dragon::CRYSTAL_IDS {
            self.crystals
                .get((victim - crate::game::dragon::CRYSTAL_IDS) as usize)
                .map_or(victim, |crystal| crystal.id)
        } else {
            victim
        };
        let enchanted =
            self.evaluate_weapon_damage(weapon, attacker.map(|id| (id, victim)), ctx, base);
        if trident {
            enchanted
        } else {
            shot.arrow_damage_with_base(f64::from(enchanted)) + shot.bonus.damage
        }
    }
    pub(super) fn drop_death_loot(
        &mut self,
        m: &mut Mob,
        player_uuid: Option<u128>,
        player_killed: bool,
        killer: horizon_world::loot::LootEntity,
        consumed: bool,
        pos: [f64; 3],
        source: Option<(&'static str, u32)>,
    ) {
        use crate::game::commands::{Target, without_id};
        use horizon_client::mobs::{Who, drops};
        use horizon_world::loot::{LootDamage, LootEntity};
        let accepted = m
            .accepted_hit
            .take()
            .filter(|hit| hit.belongs_to(m.last_damage));
        if let Some(body) = self.mobs.iter_mut().find(|body| body.id == m.id) {
            body.accepted_hit = None;
        }
        let weapon = accepted.as_ref().and_then(|hit| hit.weapon.as_ref());
        let weapon = weapon.and_then(|stack| stack.try_into_api().ok());
        let Some(loot) = self.server_loot.get() else {
            return;
        };
        let player = || killer.clone();
        let mut direct_nbt = m.last_direct_nbt.as_deref().cloned().map(without_id);
        // The entity that caused the blow, read before the roll borrows the game.
        let attacker = m.last_damage.and_then(|(d, _)| d.attacker);
        let mut causing_mob = match attacker {
            Some(Who::Mob(id)) => {
                let target = self.level_entity(id as i32).unwrap_or(Target::Mob(id));
                self.death_loot_entity(target)
            }
            _ => None,
        };
        // A command's direct entity is still in the level: read it unless the cause stands for it.
        let caused = attacker == Some(Who::Player) || causing_mob.is_some();
        let mut live_direct = (m.last_direct_holder.as_deref())
            .filter(|(_, same)| !same || !caused)
            .and_then(|(name, _)| self.target_of_holder(name))
            .and_then(|direct| self.death_loot_entity(direct));
        let damage = m.last_damage.map(|(d, _)| {
            let source = match d.attacker {
                Some(Who::Player) => Some(player()),
                Some(Who::Mob(id)) => causing_mob
                    .take()
                    // A charged creeper's blast kills after the creeper left the list.
                    .or_else(|| {
                        self.combat
                            .charged_exploders
                            .contains(&id)
                            .then(|| LootEntity {
                                powered: true,
                                ..LootEntity::new("minecraft:creeper")
                            })
                    }),
                None => None,
            };
            let (mut direct, is_direct) = match &m.last_direct {
                // A command or mod's explicit direct entity, which the damage type cannot name.
                // Equal entity types do not imply equal score holders.
                Some(Some(kind)) => {
                    let holder = m.last_direct_holder.as_deref();
                    let same = holder.map(|(_, same)| *same);
                    let mut direct = live_direct
                        .take()
                        .or_else(|| {
                            source
                                .clone()
                                .filter(|s| same != Some(false) && s.kind == *kind)
                        })
                        .unwrap_or_else(|| LootEntity {
                            kind: kind.clone(),
                            ..LootEntity::default()
                        });
                    direct.scores = holder
                        .map(|(name, _)| self.holder_scores(name))
                        .unwrap_or_default();
                    (Some(direct), same)
                }
                Some(None) => (None, Some(source.is_none())),
                None => match projectile_entity(d.kind) {
                    Some(kind) => (
                        Some(LootEntity {
                            kind: kind.into(),
                            ..LootEntity::default()
                        }),
                        Some(false),
                    ),
                    None => {
                        let mut direct = source.clone();
                        let damage_type = source_damage_type(d);
                        // A blast, a snowball or a spit is not its sender. A guardian's beam is.
                        if let Some(direct) = &mut direct
                            && !horizon_client::health::direct_entity_source(damage_type)
                            && damage_type != "minecraft:magic"
                        {
                            direct.effects.clear();
                            direct.nbt = None;
                            direct.living &=
                                !horizon_client::health::names_its_projectile(damage_type);
                        }
                        (direct, Some(true))
                    }
                },
            };
            if let Some((direct, nbt)) = direct.as_mut().zip(direct_nbt.take()) {
                direct.nbt = Some(nbt);
            }
            LootDamage {
                kind: source_damage_type(d).into(),
                source,
                direct,
                is_direct,
            }
        });
        let vehicle = self.vehicle_loot_entity(m.extra.mount);
        let mut this = LootEntity {
            vehicle: vehicle.map(Box::new),
            ..LootEntity::default()
        };
        self.put_loot_nbt(&mut this, Target::Mob(m.id));
        let kind = crate::game::native_hooks::mob_kind(m);
        let death = drops::Death {
            loot: &loot,
            damage,
            player: player_uuid.is_some().then(player),
            player_killed,
            luck: 0.0,
            vehicle: this.vehicle.map(|vehicle| *vehicle),
            nbt: this.nbt,
            mob_drops: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS),
            world_seed: self.level.seed,
            raid_at: self.raid_at_mob(m),
            custom_data: Some(self.mob_custom_data(m)),
            scores: self.known_scores(crate::game::commands::Target::Mob(m.id)),
        };
        let raider = horizon_client::mobs::raider::is_raider(m.species());
        let to_stack = |stack: &horizon_world::loot::LootStack| {
            if raider && stack.item == horizon_client::mobs::raider::BANNER {
                horizon_client::mobs::raider::ominous_banner()
            } else {
                from_loot(stack)
            }
        };
        // LootContextParams.ORIGIN of a death: the mob's position.
        let place = self.loot_place_at([m.position.x, m.position.y, m.position.z], None);
        // The enchantments that change an equipment drop's chance read the attacker's.
        let attacker_place = death
            .damage
            .as_ref()
            .and_then(|damage| damage.source.as_ref()?.position)
            .map(|at| self.loot_place_at(at, None))
            .unwrap_or_default();
        let hurt = accepted.as_ref().map(|hit| hit.source()).or_else(|| {
            source.map(|(damage_type, causing)| {
                let mut hit = death_hurt_source(damage_type, causing);
                hit.position = m.last_damage.and_then(|(damage, _)| damage.from);
                hit
            })
        });
        let enchanted_loot = hurt
            .as_ref()
            .filter(|_| mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot))
            .zip(self.effect_living_ref(Some(m.id as i32)));
        let rolled = horizon_world::loot::with_native_loot_place(place, || match enchanted_loot {
            Some((source, entity)) => {
                let mut rolls = crate::game::loot_rolls::ListenedRolls::new(self, entity, source);
                drops::roll_death(m, &death, &mut rolls)
            }
            None => {
                let mut rolls = drops::PlainRolls {
                    sequences: &mut self.rand_sequences,
                    level_random: &mut self.world.random,
                };
                drops::roll_death(m, &death, &mut rolls)
            }
        });
        let (items, skulls) = horizon_world::loot::with_native_loot_place(attacker_place, || {
            let Some(hurt) = &hurt else {
                return drops::finish_death(m, &death, rolled, None);
            };
            // GetEquipmentDropChanceEvent, asked for each slot just before its roll.
            let id = m.id;
            let mut choose = |choice: drops::EquipmentChoice<'_>| {
                let stack = match choice.stack {
                    drops::Drop::Item(stack) => to_stack(stack),
                    drops::Drop::Stack(stack) => stack.clone(),
                    _ => return choice.chance,
                };
                let mut chance = choice.chance;
                let Ok(stack) = stack.try_into_api() else {
                    return chance;
                };
                self.native_get_equipment_drop_chance(
                    mod_api::__private::GetEquipmentDropChanceCall {
                        entity: id,
                        kind: &kind,
                        slot: EquipmentSlot::ALL[choice.slot],
                        source: hurt,
                        recently_hit: player_killed,
                        stack: &stack,
                        original_chance: choice.original,
                        preserved: choice.preserved,
                        chance: &mut chance,
                    },
                );
                chance
            };
            drops::finish_death(m, &death, rolled, Some(&mut choose))
        });
        if skulls && let Some(Who::Mob(id)) = m.last_damage.and_then(|(d, _)| d.attacker) {
            // Creeper.droppedSkulls: one head per charged explosion.
            self.combat.charged_exploders.retain(|c| *c != id);
            if let Some(creeper) = self.mobs.iter_mut().find(|o| o.id == id) {
                creeper.extra.charged = false;
            }
        }
        // The item drops come before the carried block and the orbs, so the
        // mods get them all at once and they still spawn in that order.
        let mut mint = self.provenance_on().then(|| super::MobMint {
            actor: self.provenance_player_actor(player_uuid),
            transfers: Default::default(),
        });
        let mut stacks = Vec::new();
        let mut rest = Vec::new();
        for d in items {
            match d {
                drops::Drop::Item(stack) => {
                    stacks.push(to_stack(&stack));
                }
                drops::Drop::Stack(stack) => {
                    if let Some(mint) = &mut mint {
                        mint.transfers.get_mut().push(stack.clone());
                    }
                    stacks.push(stack);
                }
                other => rest.push(other),
            }
        }
        let table = drops::death_loot_table(m, death.mob_drops).filter(|t| loot.has_table(t));
        let context = LootDrops::from(mod_api::__private::built::LootDrops {
            damage_source: hurt,
            weapon: weapon.as_ref(),
            table: table.as_deref().unwrap_or_default(),
            dimension: self.dim.id(),
            origin: [m.position.x, m.position.y, m.position.z],
            block: None,
            entity: Some((m.id, &kind)),
            player: player_uuid,
            tool: None,
            explosion: None,
            used: false,
        });
        self.native_loot_drops(&context, &mut stacks);

        // Stack-only modifiers may replace or reorder table results. Custom
        // item-entity state stays on complete records outside that list.
        let mut stacks: Vec<(ItemStack, [f64; 3], i32)> = stacks
            .into_iter()
            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
            .map(|stack| (stack, pos, 0))
            .collect();
        let mut experience = None;
        for d in rest {
            match d {
                drops::Drop::CarriedBlock(state) => {
                    // Enderman.dropCustomDeathLoot: spawnAtLocation for each
                    // of the carried block's drops.
                    use horizon_client::mobs::enderman;
                    let at = [m.position.x, m.position.y, m.position.z];
                    let special = self.local_difficulty(at).special();
                    let tool = enderman::carried_block_tool(
                        &world_stations!(self).enchantments,
                        world_items!(self),
                        &mut m.random,
                        special,
                    );
                    let drops = self.roll_block_loot(
                        at.map(|c| c.floor() as i32),
                        state,
                        Some(m.id),
                        enderman::carried_block_roll(&tool),
                    );
                    let drops = self.res.items().split_stacks(drops);
                    stacks.extend(
                        drops
                            .into_iter()
                            .filter(enderman::carried_block_drop_kept)
                            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
                            .map(|stack| (stack, pos, 0)),
                    );
                }
                drops::Drop::Aged(stack, age) => {
                    let stack = to_stack(&stack);
                    if stack.count > 0 && &*stack.item != "minecraft:air" {
                        stacks.push((stack, pos, age));
                    }
                }
                drops::Drop::Experience(reward) if !consumed => experience = Some(reward),
                drops::Drop::Item(_) | drops::Drop::Stack(_) | drops::Drop::Experience(_) => {}
            }
        }
        if m.species() == Species::CopperGolem {
            // CopperGolem.dropEquipment: the preserved equipment is part of
            // dropAllDeathLoot, so the mods hear it with the rest. It is
            // `spawnAtLocation` with no offset: at the golem's feet.
            let feet = [m.position.x, m.position.y, m.position.z];
            let equipment = Self::golem_preserved_equipment(m);
            if let Some(mint) = &mut mint {
                mint.transfers.get_mut().extend(equipment.iter().cloned());
            }
            stacks.extend(equipment.into_iter().map(|stack| (stack, feet, 0)));
        }
        // Every death drop is its own ItemEntity, and the drop entity's own
        // random (not the level's) gives it the constructor's horizontal push
        // (its motion otherwise stays [0, 0.2, 0] and the drops land stacked
        // at the mob's centre, without disturbing the level random that the
        // orbs' merge ids and block ticks read next).
        let dying = DyingDrops {
            entity: m.id,
            kind: &kind,
            player: None,
            source: hurt,
            recently_hit: player_killed,
            mint,
        };
        let experience =
            experience.map(|reward| self.living_experience_drop(m.id, &kind, player_uuid, reward));
        self.drop_death_items(&dying, stacks, |_, _| None);
        if let Some(amount) = experience {
            self.spawn_orbs(pos, amount as u32);
        }
    }
}

#[cfg(test)]
#[path = "death_weapon_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "death_weapon_review_tests.rs"]
mod review_tests;
