// Level/entity event queuing, equipment break effects, streaming updates, and poses.

impl Game<'_> {
    /// Level events the game queued, for the guests (`process_level_events`).
    pub(super) fn lan_record_events(&mut self, events: &[horizon_world::level::LevelEvent]) {
        if self.audio.capture.is_none() {
            return;
        }
        for e in events {
            match e {
                horizon_world::level::LevelEvent::LevelEvent {
                    id,
                    pos,
                    data,
                    source,
                } => {
                    self.level_outbox.events.push(super::QueuedLevelEvent {
                        kind: *id,
                        pos: [pos.x, pos.y, pos.z],
                        data: *data,
                        source: *source,
                    });
                }
                // `ServerLevel.runBlockEvents` broadcasts a handled block
                // event (`ClientboundBlockEventPacket`): the guest re-runs
                // the block's `triggerEvent` — a piston's `moveBlocks` is
                // what animates the move there. `state` is the block the
                // event named, read before it ran (the packet's `block`).
                horizon_world::level::LevelEvent::BlockEntityEvent {
                    pos, state, a, b, ..
                } => {
                    self.level_outbox
                        .block_events
                        .push(([pos.x, pos.y, pos.z], *a, *b, state.0));
                }
                _ => {}
            }
        }
    }

    #[cfg(test)]
    pub(super) fn queued_entity_packets(&self) -> Vec<(i32, i8)> {
        self.level_outbox
            .entity_events
            .iter()
            .map(|event| event.packet)
            .collect()
    }

    /// `Level.broadcastEntityEvent` for the guests.
    pub(super) fn lan_entity_event(&mut self, id: i32, event: i8, at: [f64; 3]) {
        if self.audio.capture.is_some() {
            let viewers = self.lan.as_ref().and_then(|host| {
                host.hub
                    .entity_event_viewers(id, || self.known_mob_uuid(id as u32))
            });
            self.level_outbox
                .entity_events
                .push(super::QueuedEntityEvent {
                    packet: (id, event),
                    viewers,
                });
        }
        // Event 16: zombie villagers play their cure sound on each client.
        if event == 16 && self.options.execution_role.is_client() {
            self.zombie_villager_cure_sound(id as u32);
        }
        // Event 32: a window that simulates the world itself wobbles the
        // stand and hears its hit (ArmorStand.handleEntityEvent).
        if event == super::armor_stands::ARMOR_STAND_HIT_EVENT
            && self.options.execution_role.is_client()
        {
            self.armor_stand_hit_event(id as u32);
        }
        // Event 63: a sniffer's digging sound loop starts (ClientPacketListener.handleEntityEvent 63).
        if event == 63 && self.options.execution_role.is_client() {
            self.start_sniffer_digging_sound(id as u32);
        }
        // Event 21: a window that simulates the world itself is its own
        // client, and hears the guardian's hum too.
        if event == 21 && self.options.execution_role.is_client() {
            self.start_guardian_sound(id as u32);
        }
        // Events 53 and 54: honey crumbs while sliding, and the landing burst
        // (`HoneyBlock.showSlideParticles` / `showJumpParticles`), drawn by the
        // client that runs the world.
        if self.options.execution_role.is_client()
            && horizon_client::landing::honey_particle_count(event).is_some()
        {
            self.honey_entity_particles(at, event);
        }
        // Event 2: a mob's spear hit felt; the same window hears its own mob's hit.
        if event == 2 && self.options.execution_role.is_client() {
            self.remote_kinetic_hit(id);
        }
        // Fox.handleEntityEvent 45: the same window draws the eating crumbs.
        if event == 45 && self.options.execution_role.is_client() {
            self.fox_eat_particles(id as u32);
        }
        // Rabbit.handleEntityEvent 1: the same window draws the hop's dust
        // crumb its own copy of the rabbit throws up.
        if event == 1 && self.options.execution_role.is_client() {
            self.rabbit_hop_particles(id as u32);
        }
        // Entity event 35: a mob's death protection fired
        // (`LivingEntity.checkTotemDeathProtection`); the clients draw the
        // totem particles and play its sound.
        if event == 35 && self.options.execution_role.is_client() {
            self.remote_totem(id);
        }
    }
    /// `ServerPlayer.onEquippedItemBroken` for the acting player (the guest whose turn it
    /// is, else the host): the broken statistic, then `level.broadcastEntityEvent` of the
    /// slot's break event, which each client answers with `breakItem` (the sound and the
    /// crumbs, `remote_equipment_break`). Without a hub to tell, they are played here.
    pub(super) fn player_equipment_broke(
        &mut self,
        slot: horizon_core::equipment_slot::EquipmentSlot,
        stack: &horizon_client::items::ItemStack,
    ) {
        use horizon_core::equipment_slot::EquipmentSlot;
        if stack.stack_id.is_tracked() && self.provenance_player_destruction_on() {
            let saved_slot = match slot {
                EquipmentSlot::MainHand => Some(self.selected as u16),
                EquipmentSlot::OffHand => Some(150),
                EquipmentSlot::Head => Some(103),
                EquipmentSlot::Chest => Some(102),
                EquipmentSlot::Legs => Some(101),
                EquipmentSlot::Feet => Some(100),
                EquipmentSlot::Body => {
                    horizon_client::save::saved_slot(horizon_items::equipment::BODY).map(u16::from)
                }
                EquipmentSlot::Saddle => {
                    horizon_client::save::saved_slot(horizon_items::equipment::SADDLE)
                        .map(u16::from)
                }
            };
            if let Some(slot) = saved_slot {
                self.provenance_record_gone(
                    slot,
                    stack.clone(),
                    horizon_core::provenance::Destroy::Broke,
                );
            }
        }
        self.award_stat("broken", &stack.item, 1);
        let event = match slot {
            EquipmentSlot::MainHand => 47,
            EquipmentSlot::OffHand => 48,
            EquipmentSlot::Head => 49,
            EquipmentSlot::Chest => 50,
            EquipmentSlot::Legs => 51,
            EquipmentSlot::Feet => 52,
            EquipmentSlot::Body => 65,
            EquipmentSlot::Saddle => 68,
        };
        // The mods hear a server player's break (a creative player's gear takes no wear).
        if !self.creative
            && let (Some(uuid), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_destroy_item(uuid, &name, &stack.item, equipment_slot_name(slot));
        }
        let Some(at) = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        else {
            return;
        };
        let told = self.lan_acting.is_some();
        if told {
            self.guest_equipment_breaks.push(event);
        }
        if told && !self.options.execution_role.is_client() {
            return;
        }
        // LivingEntity.breakItem: the stack's break sound where it stands, then the crumbs.
        self.break_sound_at(stack, at);
        self.eat_particles(stack, 5);
    }
    /// `LivingEntity.onEquippedItemBroken` for a mob: the slot's break event to the
    /// guests, and, in a window that is its own client, `breakItem` of the stack that
    /// broke here — its own copy of the mob has already lost it (the clients the event
    /// precedes still have it, `remote_equipment_break`).
    pub(super) fn mob_equipment_broke(
        &mut self,
        id: u32,
        slot: horizon_core::equipment_slot::EquipmentSlot,
        stack: &horizon_client::items::ItemStack,
        at: [f64; 3],
    ) {
        let event = horizon_client::mobs::item_break::equipment_break_event(slot);
        self.lan_entity_event(id as i32, event, at);
        if self.options.execution_role.is_client() {
            self.mob_break_item(id as i32, stack, at);
        }
    }
    /// `ServerPlayer.crit` (or `magicCrit` when `magic`): this window's
    /// emitter, and an animation for the attacker's client and observers once
    /// the hub is back in place.
    pub(super) fn critical_hit(
        &mut self,
        attacker: Option<u32>,
        id: i32,
        feet: [f64; 3],
        width: f64,
        height: f64,
        magic: bool,
    ) {
        use horizon_client::particles::{
            ParticleOptions, ParticleType, TrackingBody, TrackingTarget,
        };
        let particle = if magic {
            ParticleType::EnchantedHit
        } else {
            ParticleType::Crit
        };
        let body = self.mob_index.get(&self.mobs, id as u32).map_or(
            TrackingBody {
                feet,
                width,
                height,
            },
            super::render_tick::mob_tracking_body,
        );
        self.particles.tracking_emitter(
            ParticleOptions::simple(particle),
            TrackingTarget::Entity(id),
            body,
        );
        if self.audio.capture.is_some() {
            self.level_outbox.critical_hits.push((attacker, id, magic));
        }
    }
    /// Send the tick's level events, sounds and mob animations.
    pub(super) fn lan_flush_effects(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let critical_hits = std::mem::take(&mut self.level_outbox.critical_hits);
        let kinetic_hits = std::mem::take(&mut self.hub_outbox.kinetic_hits);
        for (state, at) in std::mem::take(&mut self.hub_outbox.cushion_breaks) {
            if let Some(id) = host
                .hub
                .registry_id("minecraft:particle_type", "minecraft:block")
            {
                host.hub.broadcast_near(
                    at,
                    32.0,
                    &C::LevelParticles(play::LevelParticles {
                        particle: horizon_protocol::entity_data::Particle {
                            id,
                            data: Some(horizon_protocol::entity_data::ParticleData::State(
                                state.0 as i32,
                            )),
                        },
                        override_limiter: false,
                        always_show: false,
                        pos: at,
                        dist: [0.25, 0.0625, 0.25],
                        max_speed: [0.05; 3],
                        count: 10,
                        randomization: 0,
                    }),
                    None,
                );
            }
        }
        for super::QueuedLevelEvent {
            kind,
            pos,
            data,
            source,
        } in std::mem::take(&mut self.level_outbox.events)
        {
            if kind == 2001 {
                let sounds = &self
                    .res
                    .facts()
                    .get(horizon_world::registry::BlockStateId(data as u32))
                    .sounds;
                host.broken
                    .push((pos.map(f64::from), sounds.break_sound.clone()));
            }
            let except = source.and_then(|player| {
                host.hub
                    .guests
                    .iter()
                    .find(|guest| guest.uuid == player.0)
                    .map(|guest| guest.conn)
            });
            host.hub.level_event(kind, pos, data, except);
        }
        // Level events 1010 and 1011: the guests' parrots dance or stop.
        for (pos, song) in std::mem::take(&mut self.hub_outbox.songs) {
            match song {
                Some(name) => {
                    let id = host.hub.registry_id("minecraft:jukebox_song", &name);
                    host.hub.level_event(1010, pos, id.unwrap_or(0), None);
                }
                None => host.hub.level_event(1011, pos, 0, None),
            }
        }
        for (pos, b0, b1, state) in std::mem::take(&mut self.level_outbox.block_events) {
            host.hub.block_event(&self.world, pos, b0, b1, state);
        }
        for queued in self.level_outbox.entity_events.drain(..) {
            let (id, event) = queued.packet;
            host.hub
                .queued_entity_event(id, event, queued.viewers.as_ref());
        }
        for (level, kind, pos, data) in std::mem::take(&mut self.hub_outbox.global_events) {
            host.hub.global_level_event(level, kind, pos, data);
        }
        self.lan_broadcast_effects();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.hub.guests.is_empty() {
            host.mob_state.clear();
            return;
        }
        // Hurt and death animations of mobs.
        let mut seen = HashMap::new();
        for m in &self.mobs {
            let dead = !m.alive();
            let old = host
                .mob_state
                .get(&self.dim)
                .and_then(|s| s.get(&m.id))
                .copied();
            let at = [m.position.x, m.position.y, m.position.z];
            // LivingEntity.hurtServer: a hurt that restarted the hurt time.
            if m.hurt_time > old.map_or(0, |o| o.0)
                && !dead
                && let Some((source, _)) = m.last_damage
            {
                let kind = super::creatures::source_damage_type(source);
                // The player a mob sees is the guest acting.
                let cause = source.attacker.and_then(|who| match who {
                    Who::Player => host
                        .mob_players
                        .get(&m.id)
                        .and_then(|conn| host.hub.guest(*conn))
                        .map(|g| g.entity_id),
                    Who::Mob(id) => Some(id as i32),
                });
                // A projectile is the direct entity of its hit: not tracked here.
                let direct = cause.filter(|_| super::combat::melee(source.kind));
                host.hub.damage_event(m.id as i32, kind, cause, direct, at);
            }
            if dead && !old.is_some_and(|o| o.1) {
                host.hub.entity_event(m.id as i32, 3);
            }
            // LivingEntity.swing on a server (a melee hit, a thrown potion):
            // ClientboundSwingAnimationPacket for the players around. A swing
            // started since the last flush, or restarted (its time went back).
            let swing = m.ai.swinging.then_some(m.ai.swing_time);
            if let Some(time) = swing
                && !dead
                && old.and_then(|o| o.2).is_none_or(|before| time < before)
            {
                // The packet names the hand and the animation the swing started
                // with; the swing records the arm, so the main hand is the
                // right one unless the mob is left-handed.
                host.hub.swing(
                    m.id as i32,
                    m.swing_is_off_hand(),
                    m.anim.swing_animation,
                    at,
                    None,
                );
            }
            // An alive mob with no hurt time and no swing is exactly the default an
            // absent entry stands for; only active transitions need state.
            if m.hurt_time != 0 || dead || swing.is_some() {
                seen.insert(m.id, (m.hurt_time, dead, swing));
            }
        }
        for d in self.dragon.iter().filter(|d| d.id != 0) {
            let id = d.id;
            let dead = !d.alive();
            let old = host
                .mob_state
                .get(&self.dim)
                .and_then(|s| s.get(&id))
                .copied();
            let at = [d.position.x, d.position.y, d.position.z];
            if d.hurt_time > old.map_or(0, |o| o.0) && !dead {
                let (kind, cause, direct) =
                    d.last_source.unwrap_or(("minecraft:generic", None, None));
                host.hub.damage_event(id as i32, kind, cause, direct, at);
            }
            if d.hurt_time != 0 || dead {
                seen.insert(id, (d.hurt_time, dead, None));
            }
        }
        host.mob_state.insert(self.dim, seen);
        // Level.broadcastEntityEvent(player, 2) of a spear's stab.
        for attacker in kinetic_hits {
            if let Some(g) = attacker.and_then(|conn| host.hub.guest(conn)) {
                host.hub.entity_event(g.entity_id, 2);
            }
        }
        for (attacker, target, magic) in critical_hits {
            let Some(attacker) =
                attacker.and_then(|conn| host.hub.guest(conn).map(|g| g.entity_id))
            else {
                continue;
            };
            host.hub.critical_hit(attacker, target, magic);
        }
    }

    /// Keep the chunks around every guest loaded.
    pub(super) fn lan_update_streaming(&mut self) {
        if let Some(host) = self.lan.as_mut()
            && !host.hub.level_alias.same(self.world.chunks.alias())
        {
            host.hub.level_alias = self.world.chunks.alias().clone();
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        // DistanceManager.PlayerTicketTracker: every chunk within the server's view distance
        // (Chebyshev) of a player holds a PLAYER_LOADING ticket at the entity-ticking level (31),
        // whatever the player asked for; levels rise by one a chunk, so FULL (33) reaches two
        // chunks past it. An extra area finishes its chunks out to its radius + 1. That covers what
        // the player tracks (`ChunkTrackingView`, within its view distance + 1) and those chunks'
        // lit neighbours. The viewed areas (arismoko/horizon#3716) are squares of their own.
        let radius = host.hub.config.view_distance + 1;
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        // The held players are sent the level, so their chunks are kept as the placed ones'.
        self.streaming.extra = host
            .loading_chunks(rule)
            .map(|chunk| (chunk, radius))
            .chain(
                self.arrival_chunks(self.dim)
                    .into_iter()
                    // An arrival keeps only its landing spot lit enough to resolve (the 3x3
                    // `resolve_arrivals` checks), where it then ticks without a player.
                    .map(|chunk| (chunk, 1)),
            )
            // A region has a copy of every ticket of its level: only those on its own ground are its
            // to load. An area finishes out to its radius + 1.
            .chain(
                self.portal_ticket_areas()
                    .into_iter()
                    .chain(self.spawn_ticket_areas())
                    .filter(|&(chunk, r)| self.streaming.holds_any(chunk, r + 1)),
            )
            .chain(self.viewed_extra())
            // The chunk the world spawn search is waiting for after a reset, which no player has loaded.
            .chain(self.world_spawn_search_area())
            .collect();
    }

    /// `Entity.setPose` for the server's players: the mods hear each placed
    /// guest's change of pose. Nothing is kept while no mod listens.
    fn lan_guest_poses(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if !mod_api::__private::listened(mod_api::HookId::EntityPoseChange) {
            host.poses.clear();
            return;
        }
        host.poses
            .retain(|conn, _| host.hub.guest(*conn).is_some_and(|g| g.placed));
        let mut changed = Vec::new();
        for g in host.hub.guests.iter().filter(|g| g.placed) {
            let to = g.pose();
            let from = host.poses.insert(g.conn, to).unwrap_or_default();
            if from != to {
                changed.push((g.uuid, g.name.clone(), from, to));
            }
        }
        for (uuid, name, from, to) in changed {
            self.native_entity_pose_change(uuid, &name, from.name(), to.name());
        }
    }

    /// `AbstractBedBlock.getBedOrientation` of the block at `head`, as a
    /// sleeping model lies by it (`ints[1]`, `villager::sleep_pose`): a bed's
    /// `facing`, and nothing for any other block, whatever way it faces.
    pub(super) fn bed_facing(&self, head: [i32; 3]) -> i32 {
        let state = self.world.block(head[0], head[1], head[2]);
        let facing = self
            .pack
            .assets
            .registry
            .state(state)
            .filter(|_| self.is_bed(state))
            .and_then(|s| s.properties.get("facing"))
            .map(String::as_str);
        horizon_client::mobs::villager::bed_facing_code(facing)
    }
}
