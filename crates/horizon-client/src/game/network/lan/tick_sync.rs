// Per-tick entity snapshotting, effect particles, and tracking sync helpers.

impl Game<'_> {
    /// The entities guests track: mobs, items and the rest (game/network/lan_entities.rs).
    /// Only the entities whose id is above `after` (0: all of them). With
    /// `kept`, idle mobs and items no client can pair with are described bare
    /// (game/network/lan_idle.rs).
    pub(super) fn lan_entities(
        &mut self,
        out: &mut States,
        drain_minecart_steps: bool,
        after: u32,
        mut kept: Option<&mut super::lan_idle::IdlePass<'_>>,
    ) {
        out.clear();
        let mut states = mob_states::Later::new(self.world.game_time);
        if mod_api::__private::listened(mod_api::HookId::EffectParticleModification) {
            self.lan_effect_particles();
        }
        // ChunkMap.tick sends the changes of an entity outside the
        // entity-ticking range only when it changed section or needs sync.
        let levels = self.tickets.levels();
        let idle_at = |p: horizon_core::geometry::Vec3| {
            !levels.in_entity_ticking_range((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
        };
        for (index, m) in (self.mobs.iter().enumerate()).filter(|(_, m)| !m.removed && m.id > after)
        {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let (mob_players, hub) = (&host.mob_players, &host.hub);
            // The lead's holder: the player the mob sees, another mob or a
            // fence knot (game/network/lan_entities.rs).
            let player_entity = || {
                (mob_players.get(&m.id))
                    .and_then(|conn| hub.guest(*conn))
                    .map(|g| g.entity_id)
            };
            let leash = m.extra.leash.and_then(|h| match h {
                Holder::Player => match m.extra.leash_player {
                    Some(u) => hub
                        .guests
                        .iter()
                        .find(|g| playerdata::uuid_ints(g.uuid) == u)
                        .map(|g| g.entity_id),
                    None => player_entity(),
                },
                Holder::Mob(id) | Holder::Boat(id) => Some(id as i32),
                Holder::Knot(p) => self.knot_ids.get(&p).map(|&id| id as i32),
            });
            let idle = idle_at(m.position);
            let place = super::lan_idle::Place {
                position: [m.position.x, m.position.y, m.position.z],
                rotation: (m.yaw, m.head_pitch, m.head_yaw),
                on_ground: m.on_ground,
                velocity: [m.velocity.x, m.velocity.y, m.velocity.z],
            };
            let kind = m.kind.id.as_str();
            // A pending disguise repair forgets the entity from its viewers and drops its
            // server state, so it must be exported in full (not bare) for the re-pairing;
            // the range check uses the disguised kind, whose range may be the wider one.
            let uuid = entity_uuid(m.id);
            let shown_kind = hub.disguise_of(uuid).unwrap_or(kind);
            let bare = idle
                && (kept.as_deref_mut())
                    .is_some_and(|k| k.bare(hub, m.id as i32, shown_kind, &place))
                && !m.needs_sync
                && !hub.disguise_repair_pending(uuid);
            let slot = out.as_slice().len();
            let e = out.add(m.id as i32, entity_uuid(m.id), kind);
            e.position = place.position;
            (e.yaw, e.pitch, e.head_yaw) = place.rotation;
            e.on_ground = place.on_ground;
            e.velocity = place.velocity;
            e.needs_sync = m.needs_sync;
            e.sync_position = m.sync_position;
            e.stepped = true;
            (e.idle, e.bare) = (idle, bare);
            e.leash = leash;
            if bare {
                continue;
            }
            states.state(self, (slot, index), m, player_entity(), hub, e);
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            mob_equipment(m, &mut host.hub, &mut e.equipment);
        }
        if let Some(host) = self.lan.as_ref() {
            states.fill(self, &self.mobs, host.hub.sync_data(), out);
        }
        for d in self.dropped.iter().filter(|d| d.id > after) {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let idle = idle_at(d.position);
            let place = super::lan_idle::Place {
                position: [d.position.x, d.position.y, d.position.z],
                // Entity.getYHeadRot is 0 for an item, which never sets it.
                rotation: (d.rotation[0], d.rotation[1], 0.0),
                on_ground: d.on_ground,
                velocity: [d.velocity.x, d.velocity.y, d.velocity.z],
            };
            let uuid = entity_uuid(d.id);
            let shown_kind = host.hub.disguise_of(uuid).unwrap_or("minecraft:item");
            let bare = idle
                && (kept.as_deref_mut())
                    .is_some_and(|k| k.bare(&host.hub, d.id as i32, shown_kind, &place))
                && !d.needs_sync
                && !host.hub.disguise_repair_pending(uuid);
            let (e, stack) = out.add_drop(
                d.id as i32,
                uuid,
                (!bare).then_some(&d.stack),
                &mut host.hub,
            );
            e.position = place.position;
            (e.yaw, e.pitch, e.head_yaw) = place.rotation;
            e.on_ground = place.on_ground;
            e.velocity = place.velocity;
            (e.idle, e.bare) = (idle, bare);
            if bare {
                continue;
            }
            // `ServerEntity.getRequiresPrecisePosition` is false for an item:
            // `needs_sync` asks for its data again, not for an exact position.
            // The collision case is `full_precision_required` in the tracker.
            e.precise = false;
            e.needs_sync = d.needs_sync;
            e.vertical_collision = d.vertical_collision;
            e.horizontal_collision = d.horizontal_collision;
            // Entity.DATA_SHARED_FLAGS_ID: on fire 1, glowing 0x40 (the Glowing tag).
            let flags =
                i8::from(d.fire_ticks > 0) | i8::from(self.tracked_entity_glowing(d.id)) << 6;
            if flags != 0 {
                e.meta.push((0, serializer::BYTE, Value::Byte(flags)));
            }
            // Entity.DATA_NO_GRAVITY: Entity.isNoGravity.
            if d.no_gravity {
                e.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
            }
            e.defaults
                .push((5, serializer::BOOLEAN, Value::Bool(false)));
            e.meta.push((8, serializer::ITEM_STACK, Value::Item(stack)));
        }
        for o in self.orbs.iter().filter(|o| o.id > after) {
            let e = out.add(o.id as i32, entity_uuid(o.id), "minecraft:experience_orb");
            e.position = [o.position.x, o.position.y, o.position.z];
            e.idle = idle_at(o.position);
            e.on_ground = o.on_ground;
            e.velocity = [o.velocity.x, o.velocity.y, o.velocity.z];
            // Entity.getYHeadRot is 0 for an orb, which never sets it.
            (e.yaw, e.pitch, e.head_yaw) = (o.rotation[0], o.rotation[1], 0.0);
            // ExperienceOrb.DATA_VALUE.
            e.meta.push((8, serializer::INT, Value::Int(o.value)));
        }
        self.lan_object_states(out, drain_minecart_steps, after);
    }

    /// What the living entity `entity`, with `effects` (`active` names the
    /// nth for the mods) and `kept` from the last time, keeps now: None while
    /// its effects are unchanged, else the mods' answers for them
    /// (`effect_particle_modification`, once per effect), or none when it has
    /// no effects.
    fn modified_effect_particles<I: Iterator<Item = ShownEffect>>(
        &self,
        hub: &Hub,
        entity: u32,
        kept: Option<&ModifiedEffectParticles>,
        effects: impl Fn() -> I,
        active: impl Fn(usize) -> mod_api::ActiveEffect,
    ) -> Option<Option<ModifiedEffectParticles>> {
        if effects().next().is_none() {
            return kept.is_some().then_some(None);
        }
        if kept.is_some_and(|k| k.computed_for(effects())) {
            return None;
        }
        // Before the world has an epoch no handle can name the entity.
        let living = (self.native_lifecycle.epoch())
            .map(|epoch| mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, entity)));
        let (particles, ambient) =
            visible_effect_particles(effects().enumerate().filter_map(|(i, e)| {
                let original = effect_particle(e.effect, e.ambient);
                let mut particle = original.clone();
                let mut visible = e.visible;
                // An effect with no particle has no registry entry to name it by.
                if let (Some(living), Some(original)) = (living, &original) {
                    self.native_effect_particle_modification(
                        living,
                        &active(i),
                        original,
                        &mut particle,
                        &mut visible,
                    );
                }
                visible.then(|| (e.ambient, particle.or(original)))
            }));
        let meta = hub.particle_meta(&particles, ambient);
        Some(Some(ModifiedEffectParticles::new(effects(), meta)))
    }

    /// The entity id counter, once the entities Horizon keeps without one
    /// have theirs, while guests track the level (None otherwise).
    fn lan_ids_so_far(&mut self) -> Option<i32> {
        if self.lan.as_ref().is_none_or(|h| h.hub.guests.is_empty()) {
            return None;
        }
        self.lan_assign_ids();
        Some(self.next_entity as i32)
    }

    /// ServerLevel.tick's ChunkMap.tick point, after the block ticks and
    /// before the entities': what joined the level up to here (a falling
    /// block, a dispensed arrow, the last tick's late joins) is paired and
    /// first updated in this tick's pass (`Entities::synced`).
    /// `ServerChunkCache.tick`'s broadcast, where ServerLevel.tick runs it:
    /// after the scheduled and random ticks, before the block events, so the
    /// players get the blocks as they are then. The block log's length after
    /// it: what the tick writes from there on goes out with the next tick's.
    pub(super) fn lan_broadcast_changes(&mut self) -> Option<usize> {
        if let Some(host) = self.lan.as_mut() {
            host.hub.broadcast_changes(&mut self.world);
        }
        self.world.block_log.as_ref().map(Vec::len)
    }

    pub(super) fn lan_mark_synced(&mut self) {
        if let Some(next) = self.lan_ids_so_far()
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.synced = vec![(i32::MIN, next)];
            if let Some(before) = host.states_prev_next_entity
                && before < next as u32
            {
                let mut joined = States::default();
                self.lan_projectile_states(&mut joined, before);
                self.lan_entity_uuids(&mut joined);
                if let Some(host) = self.lan.as_mut() {
                    host.joined_early = joined;
                }
            }
        }
    }

    /// `ChunkMap.addEntity` pairs a projectile as it joins. One thrown or dispensed before the
    /// entity pass that ended in it (a snowball that hit at once) is in no state of this tick:
    /// pair it now, so its clients get its spawn, its last event and its removal.
    fn lan_pair_ended(&mut self, now: &[lan::entity::EntityState]) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let mut ended = std::mem::take(&mut host.joined_early);
        if ended.as_slice().is_empty() || !host.hub.level_tracked() {
            return;
        }
        let there: horizon_client::fast_hash::FxHashSet<i32> = now.iter().map(|e| e.id).collect();
        let ended: Vec<_> = ended
            .as_mut_slice()
            .iter()
            .filter(|e| !there.contains(&e.id))
            .cloned()
            .collect();
        host.hub.note_joined(&ended);
    }

    /// The end of such a phase: what joined during it is first updated in
    /// this tick's pass too.
    pub(super) fn lan_synced_since(&mut self, from: Option<i32>) {
        if let Some(from) = from
            && let Some(next) = self.lan_ids_so_far()
            && next > from
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.synced.push((from, next));
        }
    }

    /// The end of the level's tick: the entities added since its states were
    /// taken for the guests (a falling block's drop, a spawner's mob, the
    /// host's snowball) are paired without another tracking tick
    /// (`Hub::note_joined`). Only they are
    /// described (their ids are above the counter the states were taken at),
    /// and nothing when the counter has not moved or no client is sent the level.
    pub(super) fn lan_note_joined(&mut self) {
        if self.lan.is_none() {
            return;
        }
        // Falling blocks and primed TNT joined this tick tick after this
        // tick's tracking pass (the late ordered pass, already run by
        // now): stash their after-first-tick states for the next pass's
        // first update, as vanilla's sendEntityChanges runs after them.
        // Taken here, with the host still in the game, unlike
        // `lan_pair_joined`'s lifted build.
        if let Some(prev) = self.lan.as_ref().and_then(|h| h.states_prev_next_entity) {
            let mut first = States::default();
            self.lan_entities(&mut first, false, prev, None);
            self.lan_hook_states(&mut first);
            self.lan_entity_uuids(&mut first);
            if let Some(host) = self.lan.as_mut() {
                host.hub.note_first_states(first.as_slice());
            }
        }
        self.lan_flush_tracking();
        if let Some(host) = self.lan.as_mut() {
            host.states_prev_next_entity = host.states_next_entity.take();
        }
        self.flush_attachment_sync();
    }
    /// Deliver start/stop callbacks before sounds and attachment snapshots.
    /// A callback can spawn another entity, whose pairing is part of the same
    /// operation, as a nested ChunkMap.addEntity would be in vanilla.
    fn lan_flush_tracking(&mut self) {
        let collect = |game: &mut Self, host: &mut LanHost| {
            game.lan_pair_joined(host);
            host.hub.collect_tracking();
            !host.hub.native_tracking.is_empty()
        };
        while self.with_lan_lifted(collect) == Some(true) {
            self.run_native_tracking();
        }
    }
    /// Pair late arrivals before a sound flush as well as at the end of the
    /// tick. The counter prevents taking or draining an entity's state twice.
    pub(super) fn lan_pair_joined(&mut self, host: &mut LanHost) {
        if let Some(next) = host.states_next_entity
            && host.hub.level_tracked()
        {
            self.lan_assign_ids();
            if self.next_entity != next {
                let mut states = States::default();
                self.lan_entities(&mut states, false, next, None);
                self.lan_hook_states(&mut states);
                self.lan_entity_uuids(&mut states);
                host.hub.note_joined(states.as_slice());
            }

            host.states_next_entity = Some(self.next_entity);
        }
    }

    /// Spend the current level's forced marks after its tracker snapshot.
    pub(super) fn spend_forced_meta(&mut self) {
        self.persist.forced_meta.clear();
    }
}
