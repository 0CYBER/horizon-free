use super::*;

impl Game<'_> {
    pub(super) fn apply_damage_event_packet(&mut self, p: &play::DamageEvent) {
        let me = self.remote.as_ref().map(|r| r.entity_id);
        let own = me == Some(p.id);
        self.pvp_hurt(p.id, own, p.direct.map(|d| Some(d) == me));
        if own {
            // For `events`: this client has no combat tracker of its own here.
            let cause = self.remote.as_ref().and_then(|r| {
                r.registries
                    .name("minecraft:damage_type", p.source_type)
                    .map(str::to_owned)
            });
            let by = p
                .cause
                .map(super::super::super::wire_entity_id_to_u32)
                .and_then(|id| {
                    self.mob_index
                        .get(&self.mobs, id)
                        .map(|m| m.kind.id.to_string())
                });
            self.events
                .note_hit(cause.unwrap_or_else(|| "unknown".into()), by);
            // LivingEntity.handleDamageEvent uses the server's damage
            // type ids and skips both pitch draws for a muted hurt voice.
            let quiet = self.remote.as_ref().is_some_and(|r| {
                r.registries
                    .tag("minecraft:damage_type", "minecraft:no_hurt_sound")
                    .is_some_and(|ids| ids.contains(&p.source_type))
            });
            if let Some(pl) = self.player.as_mut() {
                pl.health.animate_hurt();
                if !quiet {
                    let pitch = horizon_client::health::sound_pitch(&mut pl.random);
                    let sound = self.remote_hurt_sound(p.source_type);
                    self.play_client_player_sound(sound, 1.0, pitch);
                }
                // DamageEvent has no amount. The pad starts at full strength
                // for any hit; use the short one-point duration. Custom input
                // sources still get the actual amount from SetHealth.
                if self.input_source.is_none()
                    && let Some(r) = self.remote.as_mut()
                {
                    r.hurt_feedback_tick = Some(r.own_tick_count);
                    self.pad_rumble(horizon_client::gamepad::Rumble::Hurt(1.0));
                }
            }
        } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
            m.limb_speed = 1.5;
            m.hurt_time = 10;
        } else {
            self.remote_dragon_hurt(p.id);
        }
        self.observe_client_living_hurt(p);
    }

    pub(super) fn apply_hurt_animation_packet(&mut self, p: &play::HurtAnimation) {
        if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
            // Player.animateHurt: the tilt turns around the yaw.
            if let Some(pl) = self.player.as_mut() {
                pl.health.animate_hurt_dir(p.yaw);
            }
        } else if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
            m.hurt_time = 10;
        } else if let Some(i) = self.carts.iter().position(|c| c.id == p.id as u32) {
            // `AbstractMinecart.animateHurt`: flip the hurt
            // direction, restart at 10, damage grows by ten times
            // itself.
            self.carts.update(i, |c| {
                c.hurt_dir = -c.hurt_dir;
                c.hurt_time = 10;
                c.damage += c.damage * 10.0;
            });
        } else if let Some(i) = self.boats.iter().position(|b| b.id == p.id as u32) {
            // `AbstractBoat.animateHurt`: the same wobble.
            self.boats.update(i, |b| {
                b.hurt_dir = -b.hurt_dir;
                b.hurt_time = 10;
                b.damage *= 11.0;
            });
        } else {
            self.remote_dragon_hurt(p.id);
        }
    }

    pub(super) fn apply_entity_event_packet(&mut self, p: &play::EntityEvent) {
        if let Some(epoch) = self.native_lifecycle.epoch() {
            let entity = mod_api::EntityRef::new(epoch, p.id as u32);
            self.native_entity_event_received(entity, p.event as u8);
        }
        if p.event == super::super::super::fireworks::FIREWORK_EXPLODE_EVENT {
            self.remote_firework_explosion(p.id);
        }
        self.remote_fangs_event(p.id as u32, p.event);
        self.remote_boat_event(p.id, p.event);
        // FishingHook.handleEntityEvent 31: a reeled-in hook pulls this player.
        self.remote_hook_event(p.id, p.event);
        // MinecartTNT.handleEntityEvent 70: prime the fuse the window draws.
        self.remote_tnt_cart_event(p.id, p.event);
        // Arrow.handleEntityEvent 0: a tipped arrow's burst of particles.
        if p.event == 0 {
            self.remote_arrow_puff(p.id as u32);
        }
        // LivingEntity.handleEntityEvent 2: a spear's hit felt.
        if p.event == 2 {
            self.remote_kinetic_hit(p.id);
        }
        // LocalPlayer.setPermissions also refreshes an open World Options screen.
        if (24..=28).contains(&p.event) && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
        {
            self.ui.registries.permission = (p.event - 24) as u8;
            self.remote_world_options_permission(p.event >= 26);
        }
        // Player.handleEntityEvent 22 / 23: reduced debug info on / off.
        if (22..=23).contains(&p.event)
            && let Some(r) = self.remote.as_mut().filter(|r| r.entity_id == p.id)
        {
            r.reduced_debug_info = p.event == 22;
            self.debug_entries.invalidate();
        }
        // Ravager.handleEntityEvent 69: the roar's puff and push.
        if p.event == 69 {
            self.remote_ravager_roar(p.id);
        }
        // ClientPacketListener.handleEntityEvent 63: a sniffer's digging sound.
        if p.event == 63 {
            self.start_sniffer_digging_sound(p.id as u32);
        }
        // ClientPacketListener.handleEntityEvent 21: a guardian's hum.
        if p.event == 21 {
            self.start_guardian_sound(p.id as u32);
        }
        // ArmorStand.handleEntityEvent 32: a first hit's sound and wobble.
        if p.event == super::super::super::armor_stands::ARMOR_STAND_HIT_EVENT {
            self.armor_stand_hit_event(p.id as u32);
        }
        // ZombieVillager.handleEntityEvent 16: the cure starts.
        if p.event == 16 {
            self.zombie_villager_cure_sound(p.id as u32);
        }
        // Armadillo.handleEntityEvent 64: the peek's playLocalSound
        // (the server sends only the event).
        if let Some(horizon_client::mobs::MobEvent::Sound(name, at, volume, pitch)) = self
            .mob_index
            .get(&self.mobs, p.id as u32)
            .and_then(|m| horizon_client::mobs::armadillo::peek_sound(m, p.event as u8))
        {
            self.audio
                .play_unshared(&format!("minecraft:{name}"), Some(at), volume, pitch);
        }
        // Witch.handleEntityEvent 15: the magic puffs over its hat.
        if p.event == 15 {
            self.witch_magic_particles(p.id as u32);
        }
        // MinecartTNT.handleEntityEvent 70: primeFuse on the client.
        if p.event == 70 {
            self.remote_cart_primed(p.id as u32);
        }
        // Fox.handleEntityEvent 45: the crumbs of the food in its mouth.
        if p.event == 45 {
            self.fox_eat_particles(p.id as u32);
        }
        // Rabbit.handleEntityEvent(1): the hop clocks, and
        // Entity.spawnSprintParticle (one block-dust crumb).
        if p.event == 1 {
            let hop = {
                let m = self.mob_index.get_mut(&mut self.mobs, p.id as u32);
                if let Some(m) = m
                    && m.species() == horizon_client::mobs::Species::Rabbit
                {
                    let sample = (m.position, m.velocity, f64::from(m.width()), m.supporting);
                    horizon_client::mobs::rabbit::hop_event(m);
                    Some(sample)
                } else {
                    None
                }
            };
            if let Some((position, movement, width, support)) = hop {
                let id = p.id as u32;
                self.sprint_particle(position, movement, support, width, |game| {
                    // this.random: the rabbit's own, x then z.
                    game.mob_index
                        .get_mut(&mut game.mobs, id)
                        .map(|m| (m.random.next_double(), m.random.next_double()))
                });
            }
        }
        if p.event == 19
            && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
        {
            horizon_client::mobs::aquatic::squid_cycle_event(m);
        }
        // LivingEntity.handleEntityEvent 55: another player swapped
        // its main and off hand (`swapHandItems`).
        if p.event == 55
            && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
        {
            m.extra.swap_hands();
        }
        // LivingEntity.handleEntityEvent 47 to 52, 65 and 68: an
        // equipped item broke (onEquippedItemBroken).
        if let Some(slot) = horizon_client::mobs::item_break::equipment_break_slot(p.event) {
            self.remote_equipment_break(p.id, slot);
        }
        // EntityEvent.DEATH: start the death animation.
        if p.event == 3
            && let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32)
        {
            m.health = 0.0;
        }
        // LivingEntity.handleEntityEvent 3 on this player: its death
        // sound at `(nextFloat() - nextFloat()) * 0.2F + 1.0F` from
        // the entity's own random, on this client alone (the server's
        // `makeSound` copy goes to everyone else).
        if p.event == 3
            && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
            && let Some(pl) = self.player.as_mut()
        {
            let sound = "minecraft:entity.player.death";
            // handleEntityEvent 3's own random: the player's, not the level's.
            let pitch = horizon_client::health::sound_pitch(&mut pl.random);
            self.play_client_player_sound(sound, 1.0, pitch);
        }
        // The events that start a mob's animation (the warden's).
        if let Some(m) = self.mob_index.get_mut(&mut self.mobs, p.id as u32) {
            horizon_client::mobs::sync::entity_event(m, p.event as u8);
        }
        // LivingEntity.handleEntityEvent 46: portal particles from the
        // old position to the new one (chorus fruit, an enderman).
        if p.event == 46 {
            self.entity_teleport_particles(p.id);
        }
        // LivingEntity.handleEntityEvent 60: the poof as the dead body goes.
        if p.event == 60
            && let Some(m) = self.mob_index.get(&self.mobs, p.id as u32)
        {
            let (at, w, h) = (m.position, f64::from(m.width()), f64::from(m.height()));
            self.death_poof([at.x, at.y, at.z], w, h);
        }
        if p.event == super::super::super::totem::TOTEM_EVENT {
            self.remote_totem(p.id);
        }
        // Mob.handleEntityEvent 20: the spawn poof.
        if p.event == 20 && self.mobs.iter().any(|m| m.id == p.id as u32) {
            self.poof_particles(p.id as u32);
        }
        // The particle bursts of Villager 12 to 14 and 42, TamableAnimal
        // and AbstractHorse 6 and 7, Animal and Allay 18, Ocelot 40 and
        // 41, Dolphin 38: the table in `entity_event_burst` is the one
        // list of them; any other event draws nothing here.
        self.entity_event_particles(p.id as u32, p.event);
        // Snowball and ThrownEgg.handleEntityEvent 3: the crumbs where
        // the projectile is (the server removes it right after).
        if p.event == 3
            && let Some(pr) = self
                .creatures
                .projectiles
                .iter()
                .find(|pr| pr.id == p.id as u32)
                .cloned()
        {
            let at = [pr.position.x, pr.position.y, pr.position.z];
            self.item_burst(at, &pr);
        }
        if p.event == super::super::super::combat::DROWN_EVENT {
            self.remote_drown(p.id);
        }
        // Entity events 53 and 54: honey crumbs while sliding, and the
        // ten from a landing (`HoneyBlock.showSlideParticles` /
        // `showJumpParticles`).
        if horizon_client::landing::honey_particle_count(p.event).is_some() {
            let at = if self.remote.as_ref().is_some_and(|r| r.entity_id == p.id) {
                self.player
                    .as_ref()
                    .map(|q| [q.position.x, q.position.y, q.position.z])
            } else {
                self.mobs
                    .iter()
                    .find(|m| m.id == p.id as u32)
                    .map(|m| [m.position.x, m.position.y, m.position.z])
            };
            if let Some(at) = at {
                self.honey_entity_particles(at, p.event);
            }
        }
        if p.event == super::super::super::consume::USE_ITEM_COMPLETE_EVENT
            && self.remote.as_ref().is_some_and(|r| r.entity_id == p.id)
        {
            self.remote_complete_using();
        }
    }

    pub(super) fn apply_set_health_packet(&mut self, p: &play::SetHealth) {
        let previous = self.remote.as_ref().map(|r| r.health.0);
        let revived = p.health > 0.0 && previous.is_some_and(|health| health <= 0.0);
        let flash = self.remote.as_mut().is_some_and(|r| {
            if revived {
                r.death_message = None;
            }
            // A later block acknowledgement must never undo SetHealth.
            r.cake_prediction = None;
            r.health = (p.health, p.food, p.saturation);
            r.own_synced.health = true;
            std::mem::replace(&mut r.flash_on_set_health, true)
        });
        if flash && let Some(pl) = &self.player {
            let damage = pl.health.health() - p.health;
            let mut hurt_time = 10;
            if damage > 0.0 && mod_api::__private::listened(mod_api::HookId::ClientLocalHurt) {
                self.native_client_local_hurt(mod_api::__private::ClientLocalHurtCall {
                    damage,
                    hurt_time: &mut hurt_time,
                });
            }
            if let Some(pl) = self.player.as_mut() {
                (pl.health).flash_health_change_for(p.health, hurt_time);
            }
        }
        // Consume at most one matching update. An absorbed hit can have
        // no health change, so don't suppress a later health-only hit.
        let felt = self.remote.as_mut().is_some_and(|r| {
            r.hurt_feedback_tick
                .take()
                .is_some_and(|tick| (0..=4).contains(&r.own_tick_count.wrapping_sub(tick)))
        });
        if flash
            && !felt
            && self.player.is_some()
            && let Some(damage) = previous
                .map(|health| health - p.health)
                .filter(|v| *v > 0.0)
        {
            self.input_feedback(horizon_client::input_source::Feedback::Hurt(damage));
        }
        self.apply_remote_health();
        // A server can heal a cancelled death without a Respawn, even after
        // the twentieth dead tick. Resume this body, not a new player.
        if revived {
            self.ui.death_time = 0;
            self.ui.death_confirm = None;
            if self.screen == Screen::Dead {
                self.set_screen(Screen::Playing);
                self.capture(true);
            }
        }
        // The death screen opens here at once. Hidden by the rule, the
        // respawn is asked for by the death packet or by the next tick
        // (`tick_remote_dead_player`, Gui.tick), which also opens the
        // screen for a player that wasn't there yet.
        let shown = self.remote.as_ref().is_none_or(|r| r.show_death_screen);
        if p.health <= 0.0 && shown && self.screen != Screen::Dead && self.player.is_some() {
            self.open_remote_death_screen();
        }
    }

    pub(super) fn apply_player_combat_kill_packet(
        &mut self,
        p: play::PlayerCombatKill,
    ) -> Result<()> {
        // The component resolves in the client's current language, as
        // the chat line does, not in the language the session joined
        // with (`Remote.lang` is the vanilla server-language table).
        let message = remote_text(&p.message);
        let me = self.remote.as_ref().is_some_and(|r| r.entity_id == p.id);
        if let Some(r) = self.remote.as_mut() {
            r.death_message = Some(message);
        }
        // ClientPacketListener.handlePlayerCombatKill: the death
        // screen, whatever health was last sent, or `respawn()` at
        // once when it is hidden.
        if me && self.screen != Screen::Dead && self.player.is_some() {
            self.agent_player_died();
            if self.remote.as_ref().is_none_or(|r| r.show_death_screen) {
                self.open_remote_death_screen();
            } else {
                self.respawn_player()?;
            }
        }
        Ok(())
    }
}
