//! Lending level slices into region workers and returning them to the server.

use super::*;

impl Game<'_> {
    /// Makes this game's streamer the region's `link` stands for: it holds the chunks of the sections the region
    /// owns in the level's map and no others, so a chunk is never finished in two games, and it runs.
    pub(in crate::game) fn own_region_streaming(&mut self, link: &RegionLink) {
        let (shared, id) = (Arc::clone(&link.shared), link.id);
        let leaving = Arc::clone(&self.regions.leaving);
        self.streaming.set_own(Some(Arc::new(move |x, z| {
            let owner = shared.map.owner_of_chunk((x, z)).filter(|o| o.id == id)?;
            Some(Tenure {
                since: owner.since,
                open: !shared.server_holds((x, z))
                    && !leaving
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains(&(x >> SECTION_SHIFT, z >> SECTION_SHIFT)),
            })
        })));
        self.streaming.paused = false;
        self.streaming.remote = false;
    }

    /// Takes a player kit from this game's host together with their `CombatTracker`.
    pub(in crate::game) fn take_player_kit(
        &mut self,
        conn: u32,
        dim: Dim,
    ) -> Option<crate::game::lan::PlayerKit> {
        let mut kit = self.lan.as_mut()?.take_player_kit(conn, dim)?;
        kit.combat = self.guest_combat.remove(&conn);
        Some(kit)
    }

    /// Gives a player kit to this game's host together with their `CombatTracker`.
    pub(in crate::game) fn give_player_kit(
        &mut self,
        mut kit: crate::game::lan::PlayerKit,
        dim: Dim,
    ) {
        let conn = kit.guest.conn;
        if let Some(combat) = kit.combat.take() {
            self.guest_combat.insert(conn, combat);
        } else {
            self.guest_combat.remove(&conn);
        }
        if let Some(host) = self.lan.as_mut() {
            host.give_player_kit(kit, dim);
        }
    }

    /// Moves `guest_combat` trackers for `conns` into a newly split region game `dest`.
    pub(in crate::game) fn lend_guest_combat(&mut self, dest: &mut Game<'_>, conns: &[u32]) {
        for &conn in conns {
            if let Some(combat) = self.guest_combat.remove(&conn) {
                dest.guest_combat.insert(conn, combat);
            }
        }
    }

    /// Region `part` of the level in place, moved into region game `w`: its chunks with their block entities,
    /// block and fluid ticks and random-tick caches, every entity that stands in it, and what is kept by block or
    /// by entity in it.
    pub(in crate::game) fn lend_region(&mut self, w: &mut Game<'_>, mut part: RegionPart) {
        // The region streams its own chunks (it loads, generates, lights and unloads them on its thread): its
        // streamer is one more of the level's, with the same generator and workers, and takes in what the lender's
        // had for the chunks that move. A game that was a region of this level before keeps its streamer.
        if w.regions.link.is_none() {
            w.streaming = self.streaming.fork();
        }
        let unlit = self
            .streaming
            .release_columns(part.world.chunks.keys().copied());
        w.streaming.adopt_columns(part.world.chunks.values());
        part.world.dirty_light.extend(unlit);
        w.world = part.world;
        w.block_ticks = part.ticks;
        w.tick_chunks.clear();
        for &key in w.world.chunks.keys() {
            if w.block_ticks.has_pending(ChunkPos::new(key.0, key.1)) {
                w.tick_chunks.wait(key);
            }
        }
        w.random_tick_sections = part.sections;
        w.rand_sequences = part.sequences;
        w.mobs.extend(part.mobs);
        w.creaking.lend_scanned(part.scanned);
        w.dropped.extend(part.dropped);
        w.orbs.extend(part.orbs);
        w.creatures.projectiles.extend(part.projectiles);
        w.falling.extend(part.falling);
        w.paintings.extend(part.paintings);
        w.item_frames.extend(part.item_frames);
        w.armor_stands.extend(part.armor_stands);
        w.cushions.extend(part.cushions);
        w.others.append(&mut part.others.into_iter().collect());
        let mut general = part.general;
        w.boats.extend(part.boats);
        w.carts.extend(part.carts);
        w.bolts = part.bolts;
        w.crystals.extend(part.crystals);
        for d in part.dragons {
            w.dragon.push(d);
        }
        w.breath_clouds
            .append(&mut part.breath_clouds.into_iter().collect());
        w.tridents.extend(part.tridents);
        w.rockets.extend(part.rockets);
        w.ominous_spawners
            .append(&mut part.ominous_spawners.into_iter().collect());
        w.tnts.extend(part.tnts);
        w.hoppers = part.hoppers;
        w.jukebox_sounds = part.jukebox_sounds;
        w.lid_openers = part.lid_openers;
        w.knot_ids = part.knot_ids;
        w.lectern_pulses = part.lectern_pulses;
        animations::install(&mut w.be_anims, &mut part.anims);
        // The ids of the region's entities: what is remembered of each goes with them.
        let mut ids: Vec<u32> = w.mobs.iter().map(|m| m.id).collect();
        ids.extend(w.dropped.iter().map(|d| d.id));
        ids.extend(w.boats.iter().map(|b| b.id));
        ids.extend(w.carts.iter().map(|c| c.id));
        ids.extend(w.armor_stands.iter().map(|s| s.id));
        ids.extend(w.orbs.iter().map(|o| o.id));
        ids.extend(w.creatures.projectiles.iter().map(|p| p.id));
        ids.extend(w.falling.iter().map(|f| f.id));
        ids.extend(w.tnts.iter().map(|t| t.id));
        ids.extend(w.tridents.iter().map(|t| t.id));
        ids.extend(w.rockets.iter().map(|r| r.id));
        ids.extend(w.crystals.iter().map(|c| c.id));
        ids.extend(w.dragon.iter().flat_map(|d| d.entity_ids()));
        ids.extend(w.bolts.iter().map(|b| b.id));
        ids.extend(w.ominous_spawners.iter().map(|o| o.id));
        ids.extend(w.breath_clouds.iter().map(|b| b.id));
        ids.extend(w.paintings.iter().map(|p| p.id));
        ids.extend(w.item_frames.iter().map(|f| f.id));
        ids.extend(w.cushions.iter().map(|c| c.id));
        ids.extend(w.others.iter().map(|o| o.id));
        ids.extend(general.iter().map(|g| g.id));
        let moved_ids: FxHashSet<u32> = ids.iter().copied().collect();
        for id in ids {
            (self.persist.stored_items).move_to(id, &mut w.persist.stored_items);
            if let Some(attached) = self.entity_attachments.remove(&id) {
                w.entity_attachments.insert(id, attached);
            }
            if let Some(u) = self.persist.uuids.remove(&id) {
                w.persist.uuids.insert(id, u);
            }
            if let Some(t) = self.persist.raw.remove(&id) {
                w.persist.raw.insert(id, t);
            }
            if let Some(t) = self.persist.custom.remove(&id) {
                w.persist.custom.insert(id, t);
            }
            if let Some(slots) = self.persist.passenger_slots.remove(&id) {
                w.persist.passenger_slots.insert(id, slots);
            }
            if self.persist.unsaved.remove(&id) {
                w.persist.unsaved.insert(id);
            }
            if let Some(v) = self.persist.no_physics.remove(&id) {
                w.persist.no_physics.insert(id, v);
            }
            if let Some(v) = self.persist.forced_meta.remove(&id) {
                w.persist.forced_meta.insert(id, v);
            }
            if self.persist.score_destroyed.remove(&id) {
                w.persist.score_destroyed.insert(id);
            }
            if let Ok(i) = self.persist.live.binary_search_by_key(&id, |e| e.0) {
                let (id, kind, _) = self.persist.live.remove(i);
                if let Err(j) = w.persist.live.binary_search_by_key(&id, |e| e.0) {
                    w.persist.live.insert(j, (id, kind, true));
                }
            }
            if self.died.remove(&id) {
                w.died.insert(id);
            }
            if let Some(v) = self.love_cause.remove(&id) {
                w.love_cause.insert(id, v);
            }
            if let Some(v) = self.last_hurt_by_player.remove(&id) {
                w.last_hurt_by_player.insert(id, v);
            }
            // Who led it to its death: the server's lead tick would drop it for a mob it does not hold.
            if let Some(v) = self.lead_killers.remove(&id) {
                w.lead_killers.insert(id, v);
            }
            // In a portal or cooling down from one: it goes on where it ticks now.
            if let Some(v) = self.portals.level.entities.remove(&id) {
                w.portals.level.entities.insert(id, v);
            }
        }
        // Unsimulated entities (`persist.unknown`) and anonymous entity NBT (`persist.anon`)
        // travel with the chunks that hold them; restored vehicle UUIDs are copied so neither
        // side spawns a duplicate chunk copy.
        for &chunk_key in w.world.chunks.keys() {
            if let Some(tags) = self.persist.unknown.remove(&chunk_key) {
                w.persist.unknown.entry(chunk_key).or_default().extend(tags);
                if let Some(data) = self.persist.unknown_custom.remove(&chunk_key) {
                    w.persist
                        .unknown_custom
                        .entry(chunk_key)
                        .or_default()
                        .extend(&data);
                }
            }
        }
        let anon_keys: Vec<_> = self
            .persist
            .anon
            .iter()
            .filter_map(|(k, (pos, _))| {
                let c = ((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
                w.world.chunks.contains_key(&c).then(|| k.clone())
            })
            .collect();
        for key in anon_keys {
            if let Some(entry) = self.persist.anon.remove(&key) {
                w.persist.anon.insert(key, entry);
            }
        }
        w.persist
            .restored
            .extend(self.persist.restored.iter().copied());
        if !general.is_empty() {
            if let Some(level) = self.level(self.dim.id()).or_else(|| w.level(self.dim.id())) {
                for row in &mut general {
                    w.rebind_transferred_entity_in(self.dim, level.epoch(), row.id, row);
                }
            }
            w.resident_entities.general.rows.extend(general);
            w.resident_entities.general.mount_writes =
                w.resident_entities.general.mount_writes.wrapping_add(1);
        }
        // Occupied player beds in the lent chunks move with them, so the region
        // holding each bed frees it when its sleeper leaves.
        let dim = self.dim;
        self.player_beds.retain(|&(d, head)| {
            let chunk = (head[0].div_euclid(16), head[2].div_euclid(16));
            if d == dim && w.world.chunks.contains_key(&chunk) {
                if !w.player_beds.contains(&(d, head)) {
                    w.player_beds.push((d, head));
                }
                false
            } else {
                true
            }
        });
        if w.persist.joined_seq == horizon_client::join_seq::JoinSeq::default() {
            w.persist.joined_seq = self.persist.joined_seq;
        } else {
            w.persist.joined_seq = w.persist.joined_seq.min(self.persist.joined_seq);
        }
        self.end
            .lend_region_state(&mut w.end, &moved_ids, |c| w.world.chunks.contains_key(&c));
        for watched in self
            .watched_vehicles
            .extract_if(.., |v| v.dim == dim && moved_ids.contains(&v.id))
        {
            w.watched_vehicles.push(watched);
        }
        let dim_id = self.dim.id();
        for (key, viewers) in self.mod_container_viewers.extract_if(|&(d, pos), _| {
            d == dim_id && w.world.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4))
        }) {
            w.mod_container_viewers.insert(key, viewers);
        }
        w.lend_raids_from(self);
        w.world.game_time = self.world.game_time;
        w.world.day_time = self.world.day_time;
        w.world.weather = self.world.weather;
        w.world.health_rules = self.world.health_rules;
        w.world.watched = self.world.watched.clone();
    }

    /// The players this game's host holds, and their fishing hooks, bound to this game's own entity table: after
    /// a region's were lent to it, or came home. A lent player left bound to the server's table had its turns on
    /// the region's thread take it out of the server's table and put it back there, and a server tick that ended
    /// in between found it still out and stopped the server (`UnbalancedPass`).
    pub(in crate::game) fn bind_lan_residents(&mut self) {
        let journal = self.resident_entities.table.borrow().producer();
        self.bind_specialized_resident_owners(&journal);
    }

    /// Region game `w`'s `PORTAL` tickets, this game's again with its ground.
    pub(super) fn take_portal_tickets_back(&mut self, w: &mut Game<'_>) {
        self.tickets
            .give_portal_tickets(w.tickets.take_portal_tickets(|_| true));
    }

    /// Region game `w`'s part of the level back in place (after the level's own data, in region order), with
    /// what its tick left for the server: level events, spills, sounds and particles for the network.
    pub(in crate::game) fn take_region_back(&mut self, w: &mut Game<'_>, chunks: &[ChunkPos]) {
        // Complete a deferred routine save while the region still owns all of its chunks,
        // entities, players, and pending portal arrivals (before landing resets its save state).
        if !self.regions.worker {
            w.flush_pending_save_for_landing();
        }
        // What the region remembers of entities that died there dies with them, before it is handed back: a
        // stale record would outlive its id and be inherited by whichever entity reuses it.
        w.prune_entity_memory();
        // Its game is recycled: what its commands still owe an answer for comes here.
        self.take_pending_answers(w);
        // Live pearls moved here keep their ticking ticket across the merge or landing.
        self.tickets.absorb_ender_pearls(&mut w.tickets);
        self.take_portal_tickets_back(w);
        self.merge_region_scores(w);
        self.take_maps_back(w);
        self.take_raids_back(w);
        self.take_level_owned_back(w);
        let stand_in = self.world.stand_in();
        let mut region_world = std::mem::replace(&mut w.world, stand_in);
        // Entities the region's chunks loaded that it has not added yet go to the server's list: its next
        // spawn step adds them, into the chunks that are home now.
        let waiting = std::mem::take(&mut region_world.loaded_entities);
        self.world.loaded_entities.extend(waiting);
        let region_ticks = std::mem::take(&mut w.block_ticks);
        let region_sections = std::mem::take(&mut w.random_tick_sections);
        let world = &mut self.world;
        std::thread::scope(|scope| {
            let back = Transfer::start(scope, move || world.take_back(region_world));
            self.block_ticks.take_back(region_ticks, chunks);
            self.random_tick_sections.take_back(region_sections);
            if let Err(e) = back.join() {
                std::panic::resume_unwind(e);
            }
        });
        w.tick_chunks.clear();
        for &pos in chunks {
            if self.block_ticks.has_pending(pos) {
                self.tick_chunks.wait((pos.x, pos.z));
            }
        }
        // The chunks are this game's streamer's now, as they were its lender's before.
        let unlit = w
            .streaming
            .release_columns(chunks.iter().map(|c| (c.x, c.z)));
        self.world.dirty_light.extend(unlit);
        self.streaming.adopt_columns(
            chunks
                .iter()
                .filter_map(|c| self.world.chunks.get(&(c.x, c.z))),
        );
        self.mobs.append(&mut w.mobs);
        self.guest_combat.extend(w.guest_combat.drain());
        self.creaking.take_scanned_back(&mut w.creaking);
        self.dropped.append(&mut w.dropped);
        self.orbs.append(&mut w.orbs);
        self.creatures
            .projectiles
            .append(&mut w.creatures.projectiles);
        self.falling.append(&mut w.falling);
        self.paintings.append(&mut w.paintings);
        self.item_frames.append(&mut w.item_frames);
        self.armor_stands.append(&mut w.armor_stands);
        self.cushions.append(&mut w.cushions);
        self.others.append(&mut w.others);
        self.boats.append(&mut w.boats);
        self.carts.append(&mut w.carts);
        self.bolts.append(&mut w.bolts);
        self.crystals.append(&mut w.crystals);
        // The End fight's own goes with the fight (`take_level_owned_back`).
        let fight_dragon = w.fight_dragon_id();
        for d in w.dragon.extract_if(|d| Some(d.id) != fight_dragon) {
            self.dragon.push(d);
        }
        self.breath_clouds.append(&mut w.breath_clouds);
        self.tridents.append(&mut w.tridents);
        self.rockets.append(&mut w.rockets);
        self.ominous_spawners.append(&mut w.ominous_spawners);
        self.tnts.append(&mut w.tnts);
        self.hoppers.extend(w.hoppers.drain());
        self.jukebox_sounds.extend(w.jukebox_sounds.drain());
        self.lid_openers.extend(w.lid_openers.drain());
        self.knot_ids.extend(w.knot_ids.drain());
        self.lectern_pulses.append(&mut w.lectern_pulses);
        animations::absorb(&mut self.be_anims, &mut w.be_anims);
        self.persist.uuids.append(&mut w.persist.uuids);
        (self.persist.stored_items).absorb(&mut w.persist.stored_items);
        self.persist.raw.extend(w.persist.raw.drain());
        self.persist.custom.extend(w.persist.custom.drain());
        self.persist
            .passenger_slots
            .extend(w.persist.passenger_slots.drain());
        for (key, tags) in w.persist.unknown.drain() {
            self.persist.unknown.entry(key).or_default().extend(tags);
            if let Some(data) = w.persist.unknown_custom.remove(&key) {
                self.persist
                    .unknown_custom
                    .entry(key)
                    .or_default()
                    .extend(&data);
            }
        }
        self.persist.anon.extend(w.persist.anon.drain());
        self.persist.unsaved.extend(w.persist.unsaved.drain());
        self.persist.no_physics.extend(w.persist.no_physics.drain());
        self.persist
            .forced_meta
            .extend(w.persist.forced_meta.drain());
        self.persist.restored.extend(w.persist.restored.drain());
        self.persist
            .score_destroyed
            .extend(w.persist.score_destroyed.drain());
        for (id, kind, _) in w.persist.live.drain(..) {
            if let Err(i) = self.persist.live.binary_search_by_key(&id, |e| e.0) {
                self.persist.live.insert(i, (id, kind, true));
            }
        }
        self.persist.joined_seq = self.persist.joined_seq.min(w.persist.joined_seq);
        self.persist.removals.append(&mut w.persist.removals);
        self.entity_attachments.extend(w.entity_attachments.drain());
        if !w.resident_entities.general.rows.is_empty() {
            w.resident_entities.general.rows.for_each_quiet(|row| {
                self.rebind_transferred_entity(row.id, row);
            });
            self.resident_entities
                .general
                .rows
                .append(&mut w.resident_entities.general.rows);
            self.resident_entities.general.mount_writes =
                self.resident_entities.general.mount_writes.wrapping_add(1);
        }
        self.died.extend(w.died.drain());
        self.love_cause.extend(w.love_cause.drain());
        self.last_hurt_by_player
            .extend(w.last_hurt_by_player.drain());
        self.lead_killers.extend(w.lead_killers.drain());
        self.portals
            .level
            .entities
            .extend(w.portals.level.entities.drain());
        for bed in w.player_beds.drain(..) {
            if !self.player_beds.contains(&bed) {
                self.player_beds.push(bed);
            }
        }
        self.end.take_region_state_back(&mut w.end);
        self.watched_vehicles.append(&mut w.watched_vehicles);
        self.mod_container_viewers
            .extend(w.mod_container_viewers.drain());
        // Portal arrivals still waiting for the region's ground, and its far references, are the server's now.
        for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
            self.give_arrivals(parcel);
        }
        self.regions.crossing.absorb(&mut w.regions.crossing);
        if !self.regions.worker {
            self.arrivals_region_home(w.regions.saves.saved);
        } else if self.regions.saves.saved != w.regions.saves.saved {
            let mine = self.regions.saves.saved > w.regions.saves.saved;
            let ahead = if mine { self.queue_id() } else { w.queue_id() };
            self.regions.tasks.arrivals.merges_ahead(ahead);
        }
        self.regions
            .saves
            .absorb(&mut w.regions.saves, self.regions.worker);
        if !self.regions.worker {
            // Landing back onto the server game: its chunks are home and entity files are
            // per-chunk, so adopt held/waiting parcels and preserve `resave` for any parcel
            // written in an earlier round than the server's last completed round.
            self.adopt_parcels_for_landing();
        }
        // What the region's tick left for the server's game, after the server's own.
        self.level_events.append(&mut w.level_events);
        self.pending.absorb(std::mem::take(&mut w.pending));
        self.spill.absorb(std::mem::take(&mut w.spill));
        self.creatures
            .lan_sounds
            .append(&mut w.creatures.lan_sounds);
        self.creatures
            .lan_particles
            .append(&mut w.creatures.lan_particles);
        self.lan_events.append(&mut w.lan_events);
        self.lan_block_events.append(&mut w.lan_block_events);
        self.lan_entity_events.append(&mut w.lan_entity_events);
        self.lan_critical_hits.append(&mut w.lan_critical_hits);
        self.lan_cushion_breaks.append(&mut w.lan_cushion_breaks);
        self.lan_songs.append(&mut w.lan_songs);
        self.lan_kinetic_hits.append(&mut w.lan_kinetic_hits);
        self.lan_global_events.append(&mut w.lan_global_events);
        self.level_teleports.append(&mut w.level_teleports);
        self.server_trips.append(&mut w.server_trips);
        // The region's running game tests move with its chunks and its test block.
        self.take_game_tests_back(w);
        w.rand_sequences = Default::default();
    }
}
