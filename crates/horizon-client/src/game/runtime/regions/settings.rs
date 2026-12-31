//! Region worker pool replenishment, entity-id blocks, and settings sync.

use super::*;

/// Entity ids a region game takes from the one global counter at a time, and how few it may have left before a
/// tick before it takes more (no tick hands out anywhere near that many). The counter only goes up, as vanilla's
/// `Entity.nextEntityId` does: a block is never given back, so what a game leaves of one is lost, at most
/// `ID_REFILL` of a block.
pub(super) const ID_BLOCK: u32 = 1 << 16;
pub(super) const ID_REFILL: u32 = 1 << 14;

/// Sections a region may hold that its players and ticking chunks no longer need before it gives them up: the
/// area follows the players in steps, not at every section they cross.
pub(super) const SHRINK_SLACK: usize = 24;

/// Region games kept ready for a region to split off into.
pub(super) const SPARE_GAMES: usize = 1;
/// Maximum idle region shells retained in [`Spares`]; excess shells are dropped outside the lock.
pub(super) const MAX_SPARES: usize = 4;

/// Whether region game `w` has nothing left to tick: no player, no chunk, no entity (including
/// End crystals, dragon, breath clouds, ominous spawners, lightning bolts, fangs, leash knots,
/// unknown/unsimulated entities, and pending loaded entities), no pending portal arrivals or
/// player trips, no held/waiting/queued crossing parcels or player transfers, no occupied bed
/// left to free, and its streamer has nothing in flight (the unloaded chunks are written).
pub(in crate::game) fn region_is_spent(w: &Game<'_>) -> bool {
    let (has_queued_parcels, has_queued_transfers) =
        w.regions.link.as_ref().map_or((false, false), |l| {
            (
                w.regions.tasks.has_parcels(l.id),
                w.regions.tasks.has_transfers(l.id),
            )
        });
    w.lan
        .as_ref()
        .is_none_or(|h| h.hub.guests.iter().all(|g| !h.hub.here(g)))
        && w.world.chunks.is_empty()
        && w.entity_count() == 0
        && w.crystals.is_empty()
        && w.breath_clouds.is_empty()
        && w.ominous_spawners.is_empty()
        && w.others.is_empty()
        && w.bolts.is_empty()
        && w.fangs.list.is_empty()
        && w.dragon.is_none()
        && w.resident_entities.knots.is_empty()
        && w.world.loaded_entities.is_empty()
        && w.persist.unknown.is_empty()
        && !w.has_portal_arrivals()
        && w.server_trips.is_empty()
        && !w.regions.crossing.has_parcels()
        && !has_queued_parcels
        && !has_queued_transfers
        && !w.player_beds.iter().any(|(d, _)| *d == w.dim)
        && !w.streaming.busy()
}

impl Game<'_> {
    /// `n` more region games made on threads of their own.
    pub(super) fn request_region_games(&mut self, n: usize) {
        let res = self.static_resources();
        for _ in 0..n {
            let (tx, rx) = std::sync::mpsc::channel();
            let (pack, options, settings) = (
                self.pack.clone(),
                self.options.clone(),
                self.settings.clone(),
            );
            let spawned = std::thread::Builder::new()
                .name("Region game maker".into())
                .spawn(move || {
                    let made = crate::game::integrated::server_game(res, pack, options, settings)
                        .map(Box::new)
                        .map_err(|e| e.to_string());
                    let _ = tx.send(made);
                });
            if spawned.is_ok() {
                self.regions.factory.push(rx);
            }
        }
    }

    /// Keeps [`SPARE_GAMES`] ready, and as many more as region threads found missing: a region splits itself at
    /// the end of its tick and takes a game for the new region from them.
    pub(super) fn stock_spares(&mut self) {
        self.collect_region_games();
        let wanted = self.regions.spares.wanted.swap(0, Ordering::Relaxed);
        let have = self.regions.spares.len() + self.regions.factory.len();
        let want = (SPARE_GAMES + wanted).min(MAX_SPARES);
        if have < want {
            self.request_region_games(want - have);
        }
    }

    /// The region games made since, set up for the level in place and kept.
    pub(super) fn collect_region_games(&mut self) {
        let mut i = 0;
        while i < self.regions.factory.len() {
            match self.regions.factory[i].try_recv() {
                Ok(made) => {
                    self.regions.factory.remove(i);
                    match made {
                        Ok(mut w) => {
                            // On the server's thread, whichever step asked: a slow one is logged by name.
                            let mut laps = SplitLaps::new("spare game");
                            w.copy_world_settings_from(self);
                            laps.lap("settings");
                            w.regions.worker = true;
                            w.next_entity = 0;
                            w.regions.entity_id_end = 0;
                            self.regions.spares.give(w);
                            laps.lap("give");
                            laps.finish();
                        }
                        Err(e) => log::warn!("a region game could not be made: {e}"),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => i += 1,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.regions.factory.remove(i);
                }
            }
        }
    }

    /// The resources as a region game holds them: its own handle, made once and kept for the server's life.
    pub(in crate::game) fn static_resources(&mut self) -> &'static Arc<Resources> {
        match self.regions.static_res {
            Some(r) => r,
            None => {
                let r: &'static Arc<Resources> = Box::leak(Box::new(Arc::clone(&self.res)));
                self.regions.static_res = Some(r);
                r
            }
        }
    }

    /// What every region game shares with the server's: the world's settings and tables, as they are now
    /// (copied again when they change: `/gamerule`, `/difficulty`, `/reload`).
    pub(in crate::game) fn copy_world_settings_from(&mut self, from: &Game<'_>) {
        self.level.clone_from(&from.level);
        self.level_shapes.clone_from(&from.level_shapes);
        self.world_root.clone_from(&from.world_root);
        // The level's save folder: the region saves the chunks and entities it unloads itself.
        self.save = Arc::clone(&from.save);
        self.world_biomes = from.world_biomes.clone();
        self.end.set_locator(from.end.locator());
        if self.dim != from.dim {
            self.dim = from.dim;
            // Its entities are the level's it now holds: bound under the level it was made for (a spare game is
            // made in the Overworld), a lookup by id in another level's region looked for them in a level it does
            // not hold and found nothing (`/kill` of the End's dragon in the island's region).
            let journal = self.resident_entities.table.borrow().producer();
            self.bind_resident_owners(&journal, self.dim.key(), true);
        }
        // The task queues are the server's, one set for all its games, and so is the global tick.
        self.regions.tasks = Arc::clone(&from.regions.tasks);
        self.regions.global = Arc::clone(&from.regions.global);
        self.serving_flags = from
            .serving_flags
            .clone()
            .or_else(|| from.serving.as_ref().map(|s| s.debug_flags()));
        // The native mods' open world: the same handles, delayed tasks, HTTP queue and detached command replies on every thread.
        self.native_lifecycle
            .share_world_from(&from.native_lifecycle);
        self.refresh_prediction_epoch();
        self.native_commands.replies = from.native_commands.replies.clone();
        self.world_flat = from.world_flat;
        self.world_debug = from.world_debug;
        self.copy_distances_from(from);
        // The server's tables, shared: building them reads every item and recipe file from disk.
        self.world_tables = from.world_tables.clone();
        self.server_loot = from.server_loot.clone();
        self.server_items.clone_from(&from.server_items);
        // The ban, op and whitelist lists, shared: a ban the anticheat makes on a region's thread is the server's.
        self.server_lists.clone_from(&from.server_lists);
        self.copy_region_permissions(from);
        self.share_spawn_conditions();
        self.copy_tick_settings_from(from);
        self.lend_scoreboard_from(from);
        self.copy_command_tables_from(from);
    }

    /// The view and simulation distance its players' tickets reach (`update_chunk_tickets`), which a running
    /// server may be given anew (`config set`, the management protocol, a mod).
    pub(super) fn copy_distances_from(&mut self, from: &Game<'_>) {
        self.settings.render_distance = from.settings.render_distance;
        self.settings.simulation_distance = from.settings.simulation_distance;
    }

    /// Whether `chunk` of the current dimension is owned or held by another game of this server
    /// (another resident region, the server's still-held set, a lent region on the server, or a
    /// section this region is leaving): saved-chunk deletion (`level_delete_chunks`) must never
    /// erase it from disk.
    pub(in crate::game) fn chunk_owned_elsewhere(&self, chunk: (i32, i32)) -> bool {
        let leaving = self
            .regions
            .leaving
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        is_chunk_owned_elsewhere(
            self.regions.link.as_ref(),
            &leaving,
            self.regions.resident.get(&self.dim),
            chunk,
        )
    }

    /// What a command is parsed against, as the server's game has it: the command tree and the registries (item
    /// ids, effects, recipes, functions, loot tables...). A region runs its players' commands itself, so
    /// `/give Bob minecraft:diamond` must find the item there. Built once by the server and copied when a
    /// datapack reload changes the server's revision, not at every lend.
    pub(super) fn copy_command_tables_from(&mut self, from: &Game<'_>) {
        // The functions a command runs (`/function`, a command block's), loaded by the server's game.
        let fns_changed = self.fns.share_from(&from.fns);
        let (a, b) = (&self.ui.registries, &from.ui.registries);
        let same = a.items.len() == b.items.len()
            && a.functions.len() == b.functions.len()
            && a.recipes.len() == b.recipes.len()
            && a.loot_tables.len() == b.loot_tables.len()
            && a.effects.len() == b.effects.len();
        if same && !fns_changed && !a.items.is_empty() {
            return;
        }
        let permission = self.ui.registries.permission;
        self.ui.registries.clone_from(&from.ui.registries);
        self.ui.registries.permission = permission;
        self.ui.registries.sender = None;
        self.ui.dispatcher =
            crate::game::chat::SessionDispatcher(Arc::clone(&from.ui.dispatcher.0));
    }

    /// What can change from tick to tick that a region reads but never writes: the rules, the difficulty, the
    /// clock, the border, the ticket levels.
    pub(in crate::game) fn copy_tick_settings_from(&mut self, from: &Game<'_>) {
        self.copy_clock_from(from);
        self.tickets
            .copy_region_state_from(&from.tickets, self.creatures.projectiles.iter());
    }

    /// [`Self::copy_tick_settings_from`] but the ticket levels, which a resident region keeps for its own players.
    pub(in crate::game) fn copy_clock_from(&mut self, from: &Game<'_>) {
        // Every region, every tick, on the server's thread: what rarely changes (the rules are a map, the
        // border a shape) is compared, and copied only when it differs; the clock is a few hundred bytes.
        if self.ui.rules != from.ui.rules {
            self.ui.rules.clone_from(&from.ui.rules);
        }
        self.ui.difficulty = from.ui.difficulty;
        self.clock.clone_from(&from.clock);
        self.ticks = from.ticks;
        if self.border != from.border {
            self.border.clone_from(&from.border);
        }
        from.copy_dim_borders_into(&mut self.regions.dim_borders);
        self.level.difficulty_locked = from.level.difficulty_locked;
    }

    /// Whether `borders` already matches this game's active border and every parked level's border.
    pub(in crate::game) fn dim_borders_match(
        &self,
        borders: &FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
    ) -> bool {
        borders.len() == 1 + self.levels.parked.len()
            && borders.get(&self.dim) == Some(&self.border)
            && self
                .levels
                .parked
                .iter()
                .all(|(dim, level)| borders.get(dim) == Some(&level.border))
    }

    /// Copies every open dimension's world border from `self` into `out` (skipping allocation when
    /// unchanged).
    pub(in crate::game) fn copy_dim_borders_into(
        &self,
        out: &mut FxHashMap<Dim, horizon_client::worldborder::WorldBorder>,
    ) {
        if self.regions.worker {
            if *out != self.regions.dim_borders {
                out.clone_from(&self.regions.dim_borders);
            }
            if out.get(&self.dim) != Some(&self.border) {
                out.insert(self.dim, self.border.clone());
            }
            return;
        }
        if self.dim_borders_match(out) {
            return;
        }
        out.clear();
        out.insert(self.dim, self.border.clone());
        for (&dim, level) in &self.levels.parked {
            out.insert(dim, level.border.clone());
        }
    }

    /// The next entity ids this region game hands out: a block of its own from `pool` (the one global counter)
    /// when the one it has runs low, so no two threads ever give out the same id. An id is handed out once in
    /// the server's life, so nothing remembered under an id in a fresh block can belong to an earlier entity.
    pub(in crate::game) fn refill_entity_ids(&mut self, pool: &AtomicU32) {
        refill_id_block(pool, &mut self.next_entity, &mut self.regions.entity_id_end);
    }
}

/// Takes a new block of ids from `pool` into (`next`, `end`) when fewer than [`ID_REFILL`] are left in the
/// current one. The counter saturates below `u32::MAX` instead of wrapping onto ids in use, so a world that
/// really runs out of ids says so (`Game::entity_ids_exhausted`) and spawns nothing.
pub(super) fn refill_id_block(pool: &AtomicU32, next: &mut u32, end: &mut u32) {
    if end.saturating_sub(*next) >= ID_REFILL {
        return;
    }
    let start = pool
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |at| {
            Some(at.saturating_add(ID_BLOCK))
        })
        .unwrap_or(u32::MAX);
    *next = start;
    *end = start.saturating_add(ID_BLOCK);
}
