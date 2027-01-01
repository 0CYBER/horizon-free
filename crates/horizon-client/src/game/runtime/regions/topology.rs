//! Dynamic region topology updates: border pausing, splitting, carving, merging, and reports.

use super::*;

impl Game<'_> {
    /// The sections this region gave up whose chunks its streamer has unloaded: released in the map, for another
    /// region or the server's game to load.
    pub(super) fn release_left_sections(&mut self, link: &RegionLink) {
        let mut leaving = self
            .regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if leaving.is_empty() {
            return;
        }
        let side = 1 << SECTION_SHIFT;
        let chunks = &self.world.chunks;
        leaving.retain(|&(sx, sz)| {
            let held = (0..side).any(|dx| {
                (0..side).any(|dz| {
                    chunks.contains_key(&((sx << SECTION_SHIFT) + dx, (sz << SECTION_SHIFT) + dz))
                })
            });
            if !held {
                link.shared.map.release(link.id, (sx, sz));
            }
            held
        });
    }

    /// Keeps still the sections of this region with a neighbour section it does not own (another region's, until
    /// the two merge, or nobody's): a block update, redstone, a fluid or a piston there would reach a chunk only
    /// the other game holds. Every section next to a ticking one is owned (its ring), so in the steady state none
    /// of the region's ticking chunks is kept still (docs/hosting.md, "Block updates at borders").
    pub(in crate::game) fn pause_border_sections(&mut self) {
        let sections = paused_border_sections(&self.regions.area);
        self.tickets
            .set_paused(Some(horizon_client::ticket_levels::Paused {
                shift: SECTION_SHIFT,
                sections,
            }));
    }

    /// The end of a region game's own tick: the sections its players and ticking chunks need now, worked out on
    /// its own thread against the level's [`SectionMap`] that every region reads.
    ///
    /// - A region whose sections fall into separate groups, [`SPLIT_SLACK`] sections further apart than a merge
    ///   needs, splits itself: each group but the one with most players is handed to a spare game
    ///   ([`Game::carve_into`]). A game for it may be missing; the region then tries again at the end of its next
    ///   tick.
    /// - Sections it needs and no region owns are claimed; a section another region owns, or one within the merge
    ///   radius of another region's, asks for a merge with that region, done at the next tick boundary
    ///   ([`Game::merge_regions`]).
    /// - Sections it no longer needs are rings until they are given up, once enough pile up ([`SHRINK_SLACK`]); the
    ///   ones it needs take the kinds this cut gives them.
    ///
    /// The chunks of an area that grew are loaded by the region's own streamer; no landing is needed for them.
    pub(in crate::game) fn region_topology(&mut self) -> Report {
        let mut report = Report::default();
        let Some(link) = self.regions.link.clone() else {
            return report;
        };
        self.release_left_sections(&link);
        // A running game test stays on one game: do not split its region until it ends.
        if self.has_active_game_tests() {
            return report;
        }
        let Some(host) = self.lan.as_ref() else {
            return report;
        };
        let view = host.hub.config.view_distance.clamp(2, 32) + 1;
        let players: Vec<(i32, i32)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && !g.is_virtual_operator())
            .map(|g| g.chunk())
            .collect();
        if players.is_empty() {
            // Nobody left in it (a leave, a player sent away): its own streamer unloads and saves the chunks they
            // kept loaded, and its entities with them. Once nothing is left the server's thread ends it, with nothing
            // to bring home; one that keeps chunks loaded by itself (`/forceload`, a portal's ticket) ticks on.
            if region_is_spent(self) {
                report.wants = Some("empty");
            }
            return report;
        }
        // Nothing to work out while no player has moved to another chunk and the chunks that tick are the
        // same: the common tick costs a pass over the chunks.
        let levels = self.tickets.levels_unpaused();
        let mix = |a: i32, b: i32| {
            (a as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (b as u32 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        };
        let mut seen = u64::from(view as u32);
        for &(x, z) in &players {
            seen = seen.wrapping_add(mix(x, z).rotate_left(11));
        }
        let ticking = self
            .world
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| levels.block_ticking(x, z));
        let mut count = 0u64;
        for (x, z) in ticking.clone() {
            seen = seen.wrapping_add(mix(x >> SECTION_SHIFT, z >> SECTION_SHIFT));
            count += 1;
        }
        seen = seen.wrapping_add(count.rotate_left(32));
        // The raids and the fight it holds keep their areas whole (game/runtime/region_level_data.rs),
        // along with any portal tickets, spawn-search chunks, and in-flight trip targets so portal
        // exit searches and landings can claim and load the sections they wait on.
        let mut anchors = self.level_anchors();
        anchors.extend(self.portal_ticket_areas());
        anchors.extend(
            self.spawn_wait
                .iter()
                .filter(|&&(dim, _)| dim == self.dim)
                .map(|&(_, chunk)| (chunk, 1)),
        );
        anchors.extend(self.server_trip_anchors());
        for &((x, z), r) in &anchors {
            seen = seen.wrapping_add(mix(x, z).rotate_left(23) ^ u64::from(r as u32));
        }
        let unchanged = self.regions.topology_seen == Some(seen);
        crate::game::region_profile::topology_scan(self.world.chunks.len(), !unchanged);
        if unchanged {
            return report;
        }
        // Split only past the slack: parts that come within the merge radius merge, and parts between the two
        // distances stay as they are.
        let cut = Regions::joined_within(ticking, &players, view, &anchors, SPLIT_SLACK);
        let mut players_in = vec![0usize; cut.count];
        for &p in &players {
            if let Some(r) = cut.of_chunk(p) {
                players_in[r] += 1;
            }
        }
        let keep = (0..cut.count)
            .max_by_key(|&g| (players_in[g], std::cmp::Reverse(g)))
            .unwrap_or(0);
        let mut carved_all = true;
        for g in (0..cut.count).filter(|&g| g != keep) {
            let Some(dest) = link.spares.take() else {
                carved_all = false;
                break;
            };
            let started = std::time::Instant::now();
            match self.carve_into(dest, cut.area_of(g), &link) {
                Ok(born) => {
                    log::info!(
                        "regions: region {} split off region {} in {:.3} ms",
                        link.id,
                        born.id,
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                    report.born.push(born)
                }
                Err(mut dest) => {
                    self.take_waiting_pearls_back(&mut dest);
                    link.spares.give(dest);
                    carved_all = false;
                    break;
                }
            }
        }
        if !report.born.is_empty() {
            report.conns = self
                .lan
                .as_ref()
                .map(|h| h.hub.guests.iter().map(|g| g.conn).collect());
        }
        if !carved_all {
            // Tried again at the end of the next tick, with the games the server's thread makes meanwhile.
            return report;
        }
        self.regions.topology_seen = Some(seen);
        let desired = cut.area_of(keep);
        // What it needs and does not own yet: claimed now, or a merge with whoever owns it.
        let mut owners: FxHashSet<RegionId> = FxHashSet::default();
        for (&section, &kind) in &desired {
            if let Some(have) = self.regions.area.get_mut(&section) {
                // Its kind is what the cut says now, weaker too: a section that ticked once and is now only in
                // a view does not reach a region two sections away.
                if *have != kind && link.shared.map.set_kind(link.id, section, kind) {
                    *have = kind;
                }
                if *have == kind {
                    continue;
                }
            }
            match link.shared.claim(link.id, section, kind) {
                Claim::Held => {
                    self.regions.area.insert(section, kind);
                    // Needed again before it was unloaded: it stays.
                    self.regions
                        .leaving
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&section);
                }
                Claim::Taken(o) => {
                    owners.insert(o.id);
                }
            }
        }
        // What it holds and no longer needs, once it is a lot.
        let stale: Vec<_> = self
            .regions
            .area
            .keys()
            .filter(|s| !desired.contains_key(s))
            .copied()
            .collect();
        // Until it is given up, a section it no longer needs is a ring: nothing in it ticks (`pause_border_sections`
        // keeps rings still) and it asks for no merge, here or in another region's check. Kept at its old kind, it
        // drew a region this one had just split off back into it, and the merged region split again at its next
        // check, over and over (#16273).
        for &section in &stale {
            if self.regions.area.get(&section) != Some(&crate::game::region_map::Kind::Ring)
                && link
                    .shared
                    .map
                    .set_kind(link.id, section, crate::game::region_map::Kind::Ring)
            {
                self.regions
                    .area
                    .insert(section, crate::game::region_map::Kind::Ring);
            }
        }
        let release_stale = stale.len() >= SHRINK_SLACK
            || (!stale.is_empty()
                && forced_footprint_dropped(
                    &link.shared,
                    &self.streaming.forced,
                    &self.regions.area,
                    &desired,
                ));
        if release_stale {
            // Given up once its streamer has unloaded their chunks ([`Game::release_left_sections`]).
            let mut leaving = self
                .regions
                .leaving
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for section in stale {
                self.regions.area.remove(&section);
                leaving.insert(section);
            }
            self.streaming.forced.retain(|&c| {
                self.regions
                    .area
                    .contains_key(&(c.0 >> SECTION_SHIFT, c.1 >> SECTION_SHIFT))
            });
        }
        // A raid or the fight whose ground went to a region carved off, or let go: the server's game hands it on.
        self.send_level_owned_home();
        // A player standing in a chunk another region owns: they ran into its area before this check could run.
        for &p in players.iter().filter(|&&p| cut.of_chunk(p) == Some(keep)) {
            if let Some(o) = link.shared.map.owner_of_chunk(p)
                && o.id != link.id
            {
                owners.insert(o.id);
            }
        }
        self.pause_border_sections();
        // Claimed first and read after, so of two regions that grow towards each other at once, at least one
        // sees the other.
        owners.extend(link.shared.map.neighbours(link.id, &self.regions.area));
        for other in owners {
            link.shared.ask_merge(link.id, other);
        }
        report
    }

    /// What the end of a region game's own tick tells the server's thread besides its topology: its players' chat
    /// lines and what it holds (for `/tps`, `server-status`,
    /// native mods and the night skip).
    pub(in crate::game) fn fill_region_report(&mut self, report: &mut Report) {
        report.saved = Some(self.regions.saves.saved);
        let chunks = self.world.chunks.len();
        let entity_types = self.active_perf_view().registry_counts();
        let entities = entity_types.iter().map(|(_, n)| *n as usize).sum();
        let Some(shell) = self.lan.as_mut() else {
            return;
        };
        report.chat.append(&mut shell.hub.region_chat_out);
        let hub = &shell.hub;
        report.conns = Some(hub.guests.iter().map(|g| g.conn).collect());
        report.seen = Some(Seen {
            chunks,
            entities,
            entity_types,
            portal: self.tickets.portal_tickets().to_vec(),
            places: hub.guests.iter().map(|g| g.chunk()).collect(),
            sleep: hub.away_sleep_for(self.dim.id()),
            wake_epoch: hub.wake_epoch,
            players: hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online())
                .map(|g| AwayPlayer {
                    conn: g.conn,
                    uuid: g.uuid,
                    sender: g.sender.clone(),
                })
                .collect(),
            status: hub
                .guests
                .iter()
                .filter(|g| g.participates_online())
                .map(|g| AwayStatus {
                    name: g.name.clone(),
                    uuid: g.uuid,
                    address: g.address,
                    latency: Arc::clone(&g.latency),
                    dimension: g.dimension,
                    position: g.position,
                })
                .collect(),
        });
    }

    /// Packets a native mod queued for this region's players ([`Game::queue_for_away`]); one for a player who is
    /// no longer here goes back to the server's thread, which finds where they are now.
    pub(in crate::game) fn send_away_out(
        &mut self,
        packets: Vec<(u128, horizon_protocol::packets::play::Clientbound, bool)>,
    ) {
        let mut back = Vec::new();
        for (uuid, packet, horizon) in packets {
            let Some(g) = self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.placed && g.uuid == uuid))
            else {
                back.push((uuid, packet, horizon));
                continue;
            };
            if !horizon || g.brand == "horizon" {
                let conn = g.conn;
                if let Some(h) = self.lan.as_ref() {
                    h.hub.send_to(conn, &packet);
                }
            }
        }
        if !back.is_empty() {
            self.regions.tasks.region(
                crate::game::region_tasks::SERVER,
                move |w| w.regions.away_out.extend(back),
                self.regions.abandoned.as_deref(),
            );
        }
    }

    /// Splits region `area` off this region game into `dest`, a spare game: the area's chunks, entities, block
    /// ticks and players, with the sections handed over in the map. The existing lend primitives do it, with this
    /// game as the one that lends. The game back, when nobody can be lent to it.
    pub(super) fn carve_into(
        &mut self,
        mut dest: Box<Game<'static>>,
        area: Area,
        link: &RegionLink,
    ) -> std::result::Result<Born, Box<Game<'static>>> {
        let _ = self.finish_player_autosaves(true);
        let Some(mut host) = self.lan.take() else {
            return Err(dest);
        };
        let id = link.ids.fetch_add(1, Ordering::Relaxed) + 1;
        let dim = self.dim;
        let mut claimed = Area::default();
        let mut neighbours: FxHashSet<RegionId> = FxHashSet::default();
        for (&section, &kind) in &area {
            if link.shared.map.hand(link.id, id, section, kind) {
                claimed.insert(section, kind);
            } else {
                match link.shared.claim(id, section, kind) {
                    Claim::Held => {
                        claimed.insert(section, kind);
                    }
                    Claim::Taken(other) => {
                        if other.id != id {
                            neighbours.insert(other.id);
                        }
                    }
                }
            }
        }
        if claimed.is_empty() {
            for other in neighbours {
                if other != link.id {
                    link.shared.ask_merge(link.id, other);
                }
            }
            self.lan = Some(host);
            return Err(dest);
        }
        for &section in area.keys() {
            self.regions.area.remove(&section);
        }
        let layout = Regions::for_area(&claimed, (id as usize) << 20);
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                host.hub.here(g) && !g.is_virtual_operator() && layout.of_chunk(g.chunk()).is_some()
            })
            .map(|g| g.conn)
            .collect();
        let guests = host.hub.hand_guests(&conns);
        let tracker = host
            .hub
            .lend_trackers(1, |chunk| layout.of_chunk(chunk))
            .into_iter()
            .next();
        // Every chunk of the area goes: a region game's chunks are all finished.
        let split = self.split_level(&layout, false);
        let part = split
            .parts
            .into_iter()
            .next()
            .expect("a part for the region");
        let mob_ids: Vec<u32> = part.mobs.iter().map(|m| m.id).collect();
        self.lend_region(&mut dest, part);
        dest.copy_world_settings_from(self);
        dest.regions.saves.inherit_from(&self.regions.saves, true);
        dest.refill_entity_ids(&link.pool);
        self.lend_maps(&mut dest);
        self.lend_level_owned(&mut dest, &|c| layout.of_chunk(c).is_some());
        dest.tickets.give_portal_tickets(
            self.tickets
                .take_portal_tickets(|c| layout.of_chunk(c).is_some()),
        );
        let mut shell = dest.lan.take().unwrap_or_else(|| host.region_shell());
        // Until the server's thread has it, it goes when this one goes.
        shell.hub.abandoned.clone_from(&host.hub.abandoned);
        host.lend_region(&mut shell, &conns, &mob_ids, dim, guests);
        if let Some(tracker) = tracker {
            shell.hub.set_tracker(tracker);
        }
        dest.lan = Some(shell);
        self.lan = Some(host);
        dest.bind_lan_residents();
        self.bind_lan_residents();
        self.lend_server_trips(&mut dest, &conns);
        self.lend_guest_combat(&mut dest, &conns);
        for other in neighbours {
            link.shared.ask_merge(id, other);
        }
        dest.regions.area = claimed;
        dest.streaming.forced = self
            .streaming
            .forced
            .iter()
            .copied()
            .filter(|&c| layout.of_chunk(c).is_some())
            .collect();
        self.streaming
            .forced
            .retain(|&c| layout.of_chunk(c).is_none());
        dest.streaming.compact_forced.clear();
        self.streaming.compact_forced.retain(|c, footprint| {
            if dest.streaming.forced.contains(c) {
                dest.streaming.compact_forced.insert(*c, *footprint);
                false
            } else {
                true
            }
        });
        dest.regions.topology_seen = None;
        let born_link = RegionLink { id, ..link.clone() };
        dest.own_region_streaming(&born_link);
        dest.regions.link = Some(born_link);
        self.region_born(&mut dest, id);
        for (_, parcel) in
            self.take_arrivals_by(|d, c| (d == dim && layout.of_chunk(c).is_some()).then_some(()))
        {
            dest.give_arrivals(parcel);
        }
        Ok(Born {
            game: dest,
            id,
            conns,
        })
    }

    /// Region game `b`, merged into this one: everything it holds (its part of the level, its entities, its
    /// players and what is kept for them) and its sections. The existing take-back primitive does it, with this
    /// game as the one that takes: nothing passes through the server's game.
    pub(in crate::game) fn absorb_region(&mut self, b: &mut Game<'_>) {
        let chunks = chunks_of(b);
        self.take_region_back(b, &chunks);
        if let (Some(host), Some(shell)) = (self.lan.as_mut(), b.lan.as_mut()) {
            host.hub.park_tracker(&mut shell.hub);
            host.take_peer_region(shell);
        }
        for (section, kind) in b.regions.area.drain() {
            let have = self.regions.area.entry(section).or_insert(kind);
            *have = (*have).max(kind);
        }
        self.streaming.forced.extend(b.streaming.forced.drain());
        self.streaming
            .compact_forced
            .extend(b.streaming.compact_forced.drain());
        // Its sections on their way out are this game's now (the map reassigns them), and leave from here.
        let left: Vec<_> = b
            .regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        self.regions
            .leaving
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(
                left.into_iter()
                    .filter(|s| !self.regions.area.contains_key(s)),
            );
        self.regions.topology_seen = None;
        // The commands it ran for other games are this one's: one queued for both runs once.
        for id in std::mem::take(&mut b.regions.ran_scatters) {
            self.note_ran_scatter(id);
        }
        self.bind_lan_residents();
    }

    /// The regions that asked for a merge ([`Game::region_topology`]), merged where both are at their tick
    /// boundary: held by the server's thread, not still ticking. One that is not waits for the next tick. The one
    /// with more chunks absorbs the other. Whether any merged.
    pub(super) fn merge_regions(&mut self, set: &mut ResidentSet) -> bool {
        let asked: Vec<(RegionId, RegionId)> = set
            .shared
            .merges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        let mut merged = false;
        for (a, b) in asked {
            let position =
                |set: &ResidentSet, id: RegionId| set.games.iter().position(|s| s.uid == id);
            let forget = |set: &ResidentSet| {
                set.shared
                    .merges
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&(a, b));
            };
            let (Some(ia), Some(ib)) = (position(set, a), position(set, b)) else {
                // One of them is gone (merged into another, or let go): the next area check asks again if need be.
                forget(set);
                continue;
            };
            // A command one of them has run and the other has still queued would run twice for the entities of
            // the first: the merge waits for the other's next tick.
            if self.regions.tasks.merge_would_repeat(a, b) {
                continue;
            }
            // Two active test runners cannot share one game: keep both regions ticking until one finishes.
            if set.games[ia]
                .game
                .as_ref()
                .is_some_and(|g| g.has_active_game_tests())
                && set.games[ib]
                    .game
                    .as_ref()
                    .is_some_and(|g| g.has_active_game_tests())
            {
                continue;
            }
            let now = std::time::Instant::now();
            for i in [ia, ib] {
                let _ = set.games[i].home(Some(now));
            }
            set.take_in_born();
            let ready = |s: &Slot| s.game.is_some();
            if !(ready(&set.games[ia]) && ready(&set.games[ib])) {
                // The one between two ticks is held for the next turn, the other parks after the tick it is in.
                for i in [ia, ib] {
                    let s = &mut set.games[i];
                    if ready(s) {
                        s.keep = true;
                    } else {
                        s.cell.want();
                    }
                }
                continue;
            }
            forget(set);
            let (keep, gone) = if set.games[ia].chunks >= set.games[ib].chunks {
                (ia, ib)
            } else {
                (ib, ia)
            };
            let mut gone_slot = set.games.remove(gone);
            let keep = if gone < keep { keep - 1 } else { keep };
            let slot = &mut set.games[keep];
            let (Some(mut big), Some(mut small)) = (slot.game.take(), gone_slot.game.take()) else {
                continue;
            };
            let mut laps = SplitLaps::new("merge");
            big.absorb_region(&mut small);
            laps.lap("absorb");
            // First the queues, as in `let_region_go`.
            self.regions.tasks.merge_region(gone_slot.uid, slot.uid);
            set.shared.map.reassign(gone_slot.uid, slot.uid);
            slot.conns.append(&mut gone_slot.conns);
            slot.chat.append(&mut gone_slot.chat);
            slot.born.append(&mut gone_slot.born);
            slot.status.append(&mut gone_slot.status);
            slot.entities += gone_slot.entities;
            slot.entity_types.append(&mut gone_slot.entity_types);
            slot.keep = false;
            slot.players.append(&mut gone_slot.players);
            slot.places.append(&mut gone_slot.places);
            slot.sleep = (
                slot.sleep.0 + gone_slot.sleep.0,
                slot.sleep.1 + gone_slot.sleep.1,
                slot.sleep.2 + gone_slot.sleep.2,
            );
            slot.chunks += gone_slot.chunks;
            slot.wants = slot.wants.or(gone_slot.wants);
            slot.save_saved = big.regions.saves.saved;
            slot.save_sent = slot.save_sent.min(gone_slot.save_sent);
            slot.game = Some(big);
            self.regions.spares.give(small);
            laps.lap("slot");
            laps.finish();
            log::info!(
                "regions: region {} merged into region {} in {:.3} ms",
                gone_slot.uid,
                slot.uid,
                now.elapsed().as_secs_f64() * 1000.0
            );
            merged = true;
        }
        merged
    }
}

/// Whether region `uid` actively owns the section of chunk `c`.
pub(super) fn region_owns(shared: &SetShared, uid: RegionId, area: &Area, c: (i32, i32)) -> bool {
    shared.map.owner_of_chunk(c).is_some_and(|o| o.id == uid)
        && area.contains_key(&(c.0 >> SECTION_SHIFT, c.1 >> SECTION_SHIFT))
}

/// Moves the server's `PORTAL` tickets on ground region `uid` owns into its game `w`: only there do they count
/// down. The server has them from before the region took the ground, or placed them there itself.
pub(super) fn hand_portal_tickets(
    server: &mut horizon_client::ticket_levels::ChunkTickets,
    shared: &SetShared,
    uid: RegionId,
    w: &mut Game<'_>,
) {
    let handed = server.take_portal_tickets(|c| region_owns(shared, uid, &w.regions.area, c));
    w.tickets.give_portal_tickets(handed);
}

impl Game<'_> {
    /// Read the latest published inputs on this region's ground at every tick,
    /// even when the server could not borrow the region between ticks.
    pub(in crate::game) fn read_region_fakes(&mut self, fakes: &[crate::game::lan::PresentFake]) {
        let (Some(link), Some(shell)) = (&self.regions.link, &mut self.lan) else {
            return;
        };
        shell.region_fakes.clear();
        shell.region_fakes.extend(
            fakes
                .iter()
                .filter(|p| region_owns(&link.shared, link.id, &self.regions.area, p.at))
                .cloned(),
        );
    }
}

/// Copies the forced chunks whose centre section `uid` actively owns into worker region `w`.
pub(super) fn sync_region_forced(
    server: &horizon_client::streaming::Streaming,
    shared: &SetShared,
    uid: RegionId,
    w: &mut Game<'_>,
) {
    let server_forced = &server.forced;
    if server_forced.is_empty()
        && w.streaming.forced.is_empty()
        && w.streaming.compact_forced.is_empty()
    {
        return;
    }
    let mine: std::collections::HashSet<(i32, i32)> = server_forced
        .iter()
        .copied()
        .filter(|&c| region_owns(shared, uid, &w.regions.area, c))
        .collect();
    // Footprints can change even if the same centre remains forced.
    w.streaming.compact_forced.clear();
    w.streaming
        .compact_forced
        .extend(mine.iter().filter_map(|c| {
            server
                .compact_forced
                .get(c)
                .map(|&footprint| (*c, footprint))
        }));
    if w.streaming.forced != mine {
        w.streaming.forced = mine;
    }
}

/// Sections of `area` kept still by [`Game::pause_border_sections`]: every ring section, and every non-ring
/// section missing at least one of its eight neighbour sections in `area`.
pub(super) fn paused_border_sections(area: &Area) -> FxHashSet<(i32, i32)> {
    let sections = area
        .iter()
        .filter(|&(_, &kind)| kind != crate::game::region_map::Kind::Ring)
        .map(|(&s, _)| s)
        .filter(|&(sx, sz)| {
            (-1..=1).any(|dx| (-1..=1).any(|dz| !area.contains_key(&(sx + dx, sz + dz))))
        });
    // A ring section's own neighbours are not the region's: its chunks tick only when they are a ticking
    // section's, which then has a ring of its own.
    let rings = area
        .iter()
        .filter(|&(_, &kind)| kind == crate::game::region_map::Kind::Ring)
        .map(|(&s, _)| s);
    sections.chain(rings).collect()
}

/// Whether any forced chunk's 5×5 `FULL` footprint overlaps a section in `area` that `desired` dropped.
pub(super) fn forced_footprint_dropped(
    shared: &SetShared,
    local: &std::collections::HashSet<(i32, i32)>,
    area: &Area,
    desired: &Area,
) -> bool {
    let dropped = |c: (i32, i32)| {
        let (x0, x1) = ((c.0 - 2) >> SECTION_SHIFT, (c.0 + 2) >> SECTION_SHIFT);
        let (z0, z1) = ((c.1 - 2) >> SECTION_SHIFT, (c.1 + 2) >> SECTION_SHIFT);
        (x0..=x1).any(|sx| {
            (z0..=z1).any(|sz| !desired.contains_key(&(sx, sz)) && area.contains_key(&(sx, sz)))
        })
    };
    shared.any_forced_in(dropped) || local.iter().copied().any(dropped)
}

/// The chunks region game `w` holds.
pub(super) fn chunks_of(w: &Game<'_>) -> Vec<ChunkPos> {
    w.world
        .chunks
        .keys()
        .map(|&(x, z)| ChunkPos::new(x, z))
        .collect()
}

/// Takes the reported sleep counts of a region that ended or landed out of the total the server's hub keeps for
/// the regions away.
#[allow(dead_code)]
pub(super) fn take_sleep(total: &mut (i64, i64, i64), region: (i64, i64, i64)) {
    total.0 = (total.0 - region.0).max(0);
    total.1 = (total.1 - region.1).max(0);
    total.2 = (total.2 - region.2).max(0);
}
