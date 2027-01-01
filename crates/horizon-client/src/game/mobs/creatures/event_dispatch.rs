//! One exhaustive dispatch per action. The caller owns the stack and keeps the
//! block-change cause in scope for the entire action, including guest routing.
mod behavior;
mod blocks;
mod combat;
mod effects;
mod spawns;

use super::{
    BlockPos, Game, MobEvent, NormalActionFrame, ProjectileKind, Result, Vec3, Who, full_id,
};

impl Game<'_> {
    /// Only `IfBroke` schedules a child frame. The parent stays suspended until
    /// the child drains, with its own record of successful breaks.
    pub(super) fn dispatch_mob_event(
        &mut self,
        e: MobEvent,
        actor: Option<u32>,
        broke: &mut Vec<u32>,
    ) -> Result<Option<NormalActionFrame>> {
        use MobEvent::*;

        match e {
            // The mob ticks' routing takes it out; one left over does nothing.
            SeePlayer { .. } => {}
            ForPlayer { conn, event } => self.route_player_mob_event(conn, *event, actor)?,
            BubbleColumnParticles { pos } => {
                self.bubble_column_particles(BlockPos::new(pos[0], pos[1], pos[2]))
            }
            LandingDust {
                state,
                at,
                count,
                speed,
            } => self.landing_dust(state, Vec3::new(at[0], at[1], at[2]), count, speed),
            SquidCycle { mob, at } => self.lan_entity_event(mob as i32, 19, at),
            RabbitHop { mob, at } => self.lan_entity_event(mob as i32, 1, at),
            Drown { mob, at, bubbles } => self.mob_drown(mob, at, bubbles),
            PowderSnowParticle { at, velocity } => {
                self.snowflake_particle(at, velocity);
            }
            SunProtectionWear { mob } => self.wear_sun_protection(mob),
            ArmorHurt {
                mob,
                amount,
                source,
            } => self.hurt_mob_armor(mob, amount, &source),
            EquipmentBroke {
                mob,
                slot,
                stack,
                at,
            } => self.mob_equipment_broke(mob, slot, &stack, at),
            GliderWear { mob, slot } => self.wear_mob_glider(mob, slot),
            EntityEvent { mob, event, at } => self.broadcast_mob_entity_event(mob, event, at),
            LevelParticles {
                kind,
                at,
                spread,
                speed,
                count,
            } => self.mob_level_particles(kind, at, spread, speed, count),
            ItemParticles {
                item,
                at,
                spread,
                speed,
                count,
            } => self.mob_item_particles(item, at, spread, speed, count),
            Sound(name, at, volume, pitch) => {
                self.audio.play(&full_id(name), Some(at), volume, pitch)
            }
            SourcedSound(name, source, at, volume, pitch) => {
                self.audio
                    .play_on(source.index(), &full_id(name), Some(at), volume, pitch)
            }
            ProfessionWorkSound(name, at, volume, pitch) => {
                self.audio.play(&name, Some(at), volume, pitch)
            }
            LocalSound(name, at, volume, pitch) => {
                self.audio
                    .play_unshared(&full_id(name), Some(at), volume, pitch)
            }
            BoundSound {
                mob,
                sound,
                source,
                at,
                volume,
                pitch,
            } => self.play_bound_mob_sound(mob, sound, source, at, volume, pitch),
            LevelEventSound {
                sound,
                at,
                volume,
                spread,
            } => self.mob_level_sound(sound, at, volume, spread),
            LevelEventSoundUniform {
                sound,
                at,
                volume,
                scale,
                base,
            } => self.mob_uniform_level_sound(sound, at, volume, scale, base),
            SoundId(name, at, volume, pitch) => self.audio.play(&name, Some(at), volume, pitch),
            SourcedSoundId(name, source, at, volume, pitch) => {
                self.audio
                    .play_on(source.index(), &full_id(&name), Some(at), volume, pitch)
            }
            GameEvent {
                event,
                at,
                source,
                state,
            } => self.post_mob_game_event(event, at, source, state),
            LandingGameEvent {
                event,
                at,
                source,
                state,
            } => self.post_mob_landing_event(event, at, source, state),
            AttackPlayer(amount, from, attacker, motion) => {
                self.mob_melee_player(amount, from, attacker, motion, None)
            }
            // Bee.doHurtTarget: a sting that hurt leaves the stinger in the
            // body, then the poison; the bee's own stinger, calm-down and
            // sound follow only then too.
            Sting {
                target,
                amount,
                poison_ticks,
                source,
            } => self.sting(target, amount, poison_ticks, source),
            AttackPlayerWithEffect {
                attacker,
                amount,
                from,
                effect,
                ticks,
                amplifier,
                motion,
            } => self.mob_melee_player(
                amount,
                from,
                attacker,
                motion,
                Some((effect, ticks, amplifier)),
            ),
            DamagePlayer {
                amount,
                from,
                kind,
                attack,
                wielder,
            } => self.mob_damage_player(amount, from, kind, attack, wielder),
            RememberHurtTarget {
                attacker,
                target,
                require_damage,
            } => self.record_mob_hurt_target(attacker, target, require_damage),
            HitWrite(write) => self.apply_hit_write(*write),
            ElderCurse { mob, at, silent } => self.elder_curse(mob, at, silent),
            SetVelocity { target, velocity } => self.set_event_velocity(target, velocity),
            RemoveKilled { target } => self.remove_eaten_mob(target),
            Push { target, velocity } => self.push_event_target(target, velocity),
            Knockback {
                target,
                power,
                x,
                z,
                source,
                apply_blocking,
            } => self.apply_event_knockback(target, power, x, z, source, apply_blocking),
            KnockbackIfHit {
                attacker,
                target,
                power,
                x,
                z,
                source,
            } => self.apply_knockback_if_hit(attacker, target, power, x, z, source)?,
            KnockbackArmorStand {
                stand,
                power,
                x,
                z,
                source,
            } => self.ram_knockback_stand(stand, power, x, z, source),
            LidPush {
                shulker,
                area,
                delta,
            } => self.push_shulker_lid(shulker, area, delta),
            Wololo { mob } => self.wololo_sheep(mob),
            Fangs {
                at,
                yaw,
                delay,
                owner,
            } => self.add_fangs(at, yaw, delay, owner),
            Shoot(..) => {}
            ExplosionSource {
                mob,
                charged,
                name,
                in_water,
                kind,
                bounds,
            } => self.record_exploding_mob(mob, charged, name, in_water, kind, bounds),
            LingeringCloud {
                at,
                effects,
                hidden,
                ambient,
                color,
            } => {
                self.spawn_creeper_cloud(at, effects, hidden, ambient, color);
            }
            Explode(at, radius, species, silent) => {
                self.explode_from_mob_event(at, radius, species, silent)?
            }
            AttackMob {
                target,
                amount,
                source,
                motion,
            } => self.mob_melee_target(target, amount, source, motion),
            StabPostAttack {
                attacker,
                target,
                damage_type,
            } => self.mob_stab_effects(attacker, target, damage_type),
            DamageMob {
                target,
                amount,
                source,
            } => {
                self.mob_hits_mob(target, amount, source);
            }
            AttackMobWithEffect {
                target,
                amount,
                source,
                effect,
                ticks,
                amplifier,
                motion,
            } => {
                self.mob_melee_target(target, amount, source, motion);
                if self.combat.hit_landed {
                    self.apply_event_effect_to_mob(target, effect, ticks, amplifier);
                }
            }
            CubeHurtPlayer { cube, amount, from } => self.cube_strike_player(cube, amount, from)?,
            CubeHurtMob {
                cube,
                target,
                amount,
                source,
            } => self.cube_strike_mob(cube, target, amount, source)?,
            SonicBoom {
                target,
                attacker,
                from,
                direction,
            } => self.sonic_boom_strike(target, attacker, from, direction)?,
            FinishAdmiring { mob } => self.finish_admiring(mob),
            Hiss { mob } => self.play_cat_hiss(mob)?,
            Tamed { .. }
            | Buck { .. }
            | StabDismount { .. }
            | GrewUpAboard { .. }
            | EjectPassengers { .. } => self.mount_event(&e),
            IronGolemHit {
                target,
                amount,
                source,
            } => self.iron_golem_strike(target, amount, source),
            Bonemeal { mob, pos } => {
                self.villager_bonemeal(mob, BlockPos::new(pos[0], pos[1], pos[2]));
            }
            RingBell { bell } => self.ring_mob_bell(bell),
            ChestOpen { chest, open, mob } => self.golem_chest_open(chest, open, mob),
            ChestSlot { chest, slot, stack } => self.golem_chest_slot(chest, slot, stack),
            BecomeStatue { mob } => self.golem_become_statue(mob),
            EnterHive { mob, hive } => self.bee_enter_hive(mob, hive),
            ParrotToShoulder { mob } => self.parrot_to_shoulder(mob),
            Infested { at, velocities } => self.spawn_infested(at, velocities),
            Gift { target, item } => self.receive_gift(target, item),
            HurtSelf { mob, kind, amount } => self.mob_self_damage(mob, kind, amount),
            SetTarget {
                mob,
                target,
                player,
            } => self.accept_alert_target(mob, target, player),
            PiglinAlertTarget(alert) => self.piglin_alert_target(alert),
            PiglinUniversalAnger {
                mob,
                piglins,
                player,
            } => self.piglin_universal_anger(mob, &piglins, player),
            HoglinAttackTarget {
                mob,
                target,
                player,
            } => self.hoglin_attack_target(mob, target, player),
            PiglinAngerTarget {
                mob,
                target,
                player,
            } => self.piglin_anger_target(mob, target, player),
            PiglinHuntWait { mob } => self.defer_piglin_hunt(mob),
            HuntHoglin { mob, target } => self.start_hoglin_hunt(mob, target),
            Projectile(p) => self.launch_mob_projectile(p),
            BowShot { mob, weapon, arrow } => self.fire_mob_bow(mob, weapon, arrow),
            CrossbowShot { ammo, arrow } => self.fire_mob_crossbow(ammo, arrow),
            CrossbowLoad {
                mob,
                weapon,
                at,
                source,
                pitch,
            } => self.load_mob_crossbow(mob, weapon, at, source, pitch),
            Spawn(mut m) => {
                self.next_entity += 1;
                m.id = self.next_entity;
                self.mobs.push(*m);
                self.native_mobs_joined(self.mobs.len() - 1, false);
            }
            SpawnKind { kind, at, setup } => self.summon_event_mob(kind, at, setup),
            Convert {
                from,
                kind,
                params,
                after,
            } => self.convert_event(&from, kind, params, after),
            ThrowItem {
                mob,
                stack,
                at,
                motion,
                pickup_delay,
            } => self.throw_mob_stack(mob, stack, at, motion, pickup_delay),
            DropStack { mob, stack, at } => {
                self.native_entity_drop_item(mob, &stack.item, stack.count as i32, at);
                self.spawn_item_own(stack, at, 10);
            }
            DropItem {
                mob,
                item,
                count,
                at,
            } => self.drop_mob_item(mob, item, count, at),
            DropGoatHorn {
                mob,
                screaming,
                at,
                motion,
            } => self.drop_mob_goat_horn(mob, screaming, at, motion),
            DropGift { mob, table, at } => {
                // `dropFromGiftLootTable`: the table's own random
                // sequence, not the level random.
                self.drop_gift_loot(mob, table, at);
            }
            // `Level.setBlockAndUpdate`: neighbour and shape updates, so a crop
            // above trampled farmland breaks and drops.
            SetBlock { pos, state } => self.level_set(pos, state)?,
            EndermanPlaceBlock {
                mob,
                pos,
                carried,
                occupants,
            } => {
                self.enderman_place_block(mob, pos, carried, &occupants)?;
            }
            PlaceBlock { mob, pos, state } => self.mob_place_block(mob, pos, state)?,
            CropRaided {
                pos,
                state,
                old,
                mob,
            } => self.raid_crop(pos, state, old, mob)?,
            CrackTurtleEgg { pos } => self.crack_turtle_egg(pos)?,
            StepBrittleIce { pos } => {
                self.brittle_ice_step(BlockPos::new(pos[0], pos[1], pos[2]))?
            }
            BedOccupied { pos, occupied } => self.set_bed_occupied(pos, occupied),
            SetDoorOpen { pos, open } => self.set_mob_door_open(pos, open)?,
            TakeBlock { mob, pos, state } => self.take_enderman_block(mob, pos, state)?,
            IfBroke {
                mob,
                effects,
                otherwise,
            } => {
                let follow = if broke.contains(&mob) {
                    effects
                } else {
                    otherwise
                };
                return Ok(Some(NormalActionFrame {
                    events: follow.into(),
                    broke: Vec::new(),
                    actor: Some(mob),
                }));
            }
            Jump { mob } => self.request_mob_jump(mob),
            BreakDoor { mob, pos } => self.break_door_for_mob(mob, pos)?,
            DestroyProgress { mob, pos, progress } => {
                self.server_destroy_block_progress(mob as i32, pos, progress);
            }
            LevelEvent { id, pos, data } => self.level_event_at(id, pos, data),
            SetBlockName {
                mob,
                pos,
                name,
                effect,
                flags,
            } => self.set_mob_block_by_name(mob, pos, name, effect, flags)?,
            Infest {
                pos,
                infested,
                poof,
            } => self.toggle_infested_block(pos, infested, poof)?,
            BreakBlock {
                pos,
                drop,
                by,
                breaker,
            } => self.break_block_for_mob(pos, drop, by, breaker, broke)?,
            LowerCauldron { pos } => {
                self.lower_cauldron(BlockPos::new(pos[0], pos[1], pos[2]));
            }
            Particles { kind, at, count } => self.mob_particle_burst(kind, at, count),
            AroundSelf {
                mob,
                event,
                kind,
                feet,
                width,
                height,
                burst,
            } => {
                self.lan_entity_event(mob as i32, event, feet);
                self.particles_around(kind, feet, [width, height], burst)
            }
            ParticleAt { kind, at, velocity } => self.mob_particle_at(kind, at, velocity),
            ParticleColored { at, color } => self.mob_colored_particle(at, color),
            Experience { at, amount } => self.add_orb(at, amount),
            AxolotlSupportPlayer { mob } => self.support_axolotl_player(mob),
            DolphinTreasure { mob } => self.locate_dolphin_treasure(mob),
            EffectPlayer {
                effect,
                ticks,
                amplifier,
                ambient,
            } => {
                self.give_mob_effect(effect, ticks, amplifier, ambient);
            }
            EffectMob {
                target,
                effect,
                ticks,
                amplifier,
            } => self.apply_event_effect_to_mob(target, effect, ticks, amplifier),
            Ignite(target, seconds) => self.ignite_entity(target, seconds)?,
            IgniteIfHit(target, seconds) if self.combat.hit_landed => {
                self.ignite_entity(target, seconds)?
            }
            IgniteIfHit(..) => {}
            // `ItemStack.hurtEnemy` of a mob's mace smash, inside
            // `Mob.doHurtTarget`'s `if (wasHurt)`: gated on the blow
            // before it landing, like the knockback and the ignite.
            MaceHurtEnemyIfHit {
                attacker,
                target,
                fall,
                ..
            } if self.combat.hit_landed => {
                self.mob_mace_hurt_enemy(attacker, target, fall);
            }
            MaceHurtEnemyIfHit {
                attacker,
                impact,
                fall_velocity_y,
                prev_impulse,
                prev_grace,
                ..
            } => self.restore_missed_mace_impulse(
                attacker,
                impact,
                fall_velocity_y,
                prev_impulse,
                prev_grace,
            ),
            // `LivingEntity.postPiercingAttack` at the end of
            // `Mob.doHurtTarget`, whether the blow landed or not.
            PostPiercingAttack { attacker, .. } => self.mob_post_piercing_attack(attacker),
            Breed {
                parent,
                partner,
                equine,
                parent_variant,
                wolf_voice,
                experience,
            } => {
                let child = self.breed(
                    parent,
                    partner,
                    equine,
                    parent_variant,
                    wolf_voice,
                    experience,
                );
                self.native_entity_breed(parent, partner, child);
            }
            LockGaze { mob, partner } => self.lock_breeding_gaze(mob, partner),
            BreedTarget { mob, partner } => self.set_breeding_target(mob, partner),
            Retreat { mob, from, at } => self.receive_piglin_retreat(mob, from, at),
            StartRiding { rider, vehicle } => {
                self.start_riding_mob(rider, vehicle);
            }
            // Applied after the fish's tick (`apply_brain_events`).
            StartFollowing { .. } | SchoolSize { .. } | PufferfishSting { .. } => {}
            e @ LeashBreak { at: Some(_), .. } => self.leash_break_event(e),
            LeashBreak {
                mob, drop, sound, ..
            } => self.tick_break_leash(mob, drop, sound),
            NotifyLeashHolder { holder } => self.notify_event_leash_holder(holder),
            Vibration {
                from,
                to,
                ticks,
                source,
            } => self.mob_vibration_particle(source, from, to, ticks),
            DigParticles { at } => self.warden_dig_particles(at),
            BlockBreakEffect { pos, block } => self.mob_block_break_effect(pos, block),
            Darkness { at, radius, source } => self.apply_darkness(at, radius, source),
            CreakingHurt {
                home,
                by_player,
                id,
            } => self.creaking_hurt(home, id, by_player),
            CreakingTearDown { center, spread } => self.creaking_tear_down(center, spread),
            CureZombieVillager { mob } => self.cure_zombie_villager(mob),
            Reinforcements { mob, target } => self.call_reinforcements(mob, target),
            VillagerMeet { mob, other } => self.villager_meet(mob, other),
            VillagerTrade { mob, player } => self.villager_traded_by(mob, player),
            VillagerOffers { mob } => self.merchant_offers_generated(mob),
            VillagerRestock { mob } => self.merchant_restock_offers(mob),
            VillagerRestocked { mob } => self.merchant_restocked(mob),
            VillagerBirth {
                parent,
                partner,
                child,
            } => self.villager_birth(parent, partner, child),
            VillagerYieldJobSite {
                from,
                pos,
                speed,
                candidates,
            } => self.villager_yield_job_site(from, pos, speed, &candidates),
            WorkAtComposter { mob, pos } => self.villager_work_at_composter(mob, pos),
            GolemCheck { mob, needed } => self.villager_golem_check(mob, needed),
            Firework { at, color, flight } => self.villager_firework(at, color, flight),
            ThrowGift { table, from, to } => self.throw_gift(&table, from, to),
            PatrolTarget { mob, target } => self.assign_patrol_target(mob, target),
            RaiderTarget {
                mob,
                target,
                aggressive,
            } => self.set_raider_event_target(mob, target, aggressive),
            PandaSneezed { mob } => self.panda_sneezed(mob),
            FallToPassengers {
                mob,
                distance,
                modifier,
                source,
            } => self.fall_to_passengers(mob, distance, modifier, source),
            ShedScute { mob, at, pitch } => self.drop_mob_laying_loot(
                mob,
                at,
                pitch,
                "minecraft:gameplay/armadillo_shed",
                "minecraft:entity.armadillo.scute_drop",
            ),
            LayEgg { mob, at, pitch } => self.drop_mob_laying_loot(
                mob,
                at,
                pitch,
                "minecraft:gameplay/chicken_lay",
                "minecraft:entity.chicken.egg",
            ),
            GiftLoot { mob, table, at } => self.drop_mob_gift_loot(mob, table, at),
        }
        Ok(None)
    }

    fn route_player_mob_event(
        &mut self,
        conn: Option<u32>,
        mut event: MobEvent,
        actor: Option<u32>,
    ) -> Result<()> {
        // An alert carries its player itself rather than running as a guest.
        if let MobEvent::SetTarget {
            target: Who::Player,
            player,
            ..
        }
        | MobEvent::PiglinAngerTarget {
            target: Who::Player,
            player,
            ..
        }
        | MobEvent::PiglinUniversalAnger { player, .. } = &mut event
        {
            *player = conn;
            self.handle_mob_events(vec![event])?;
        // Projectiles are spawned in the world rather than run
        // as a guest, but must retain the selected guest target.
        } else if let Some(conn) = conn
            && let MobEvent::Projectile(p) = &mut event
            && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
            && *target == Some(Who::Player)
        {
            *target = self.guest_identity(conn).map(|(_, id)| Who::Mob(id));
            self.handle_mob_events(vec![event])?;
        } else if let Some(conn) = conn {
            if let Some(mob) = actor {
                self.lan_guest_mob_events(&mut vec![(conn, mob, event)]);
            } else {
                // No nested block-break actor is in scope. A
                // missing guest must not redirect to another player.
                if let Some(result) =
                    self.as_guest(conn, |game| game.handle_mob_events(vec![event]))
                {
                    result?;
                }
            }
        } else {
            self.handle_mob_events(vec![event])?;
        }
        Ok(())
    }
}
