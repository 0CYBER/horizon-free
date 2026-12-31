impl Game<'_> {
    /// `dim`'s world border (`ServerLevel.getWorldBorder`): the active level, a parked level, or
    /// the border synced into a region worker from the server.
    pub(super) fn border_of(&self, dim: Dim) -> &horizon_client::worldborder::WorldBorder {
        if dim == self.dim {
            &self.border
        } else {
            self.levels
                .parked_border(dim)
                .or_else(|| self.regions.dim_borders.get(&dim))
                .unwrap_or(&self.border)
        }
    }

    /// A new level for `dim`, opened from the save (`MinecraftServer.createLevels`).
    pub(super) fn open_level(&self, dim: Dim) -> Result<Parked> {
        // A level a mod opened has the seed and generator it asked for.
        let (generate, seed) = match self.runtime_terrain(dim) {
            Some((generate, seed)) => (Some(generate), seed),
            None => (None, self.level.seed),
        };
        let alias = horizon_core::chunk_alias::LevelAlias::new(
            super::chunk_alias::level_chunk_alias_for(dim.id(), seed),
        );
        let biomes = Arc::clone(self.world_biomes.as_ref().unwrap_or(self.res.biomes()));
        let (streaming, save, locator, generator_type) = super::world_loading::make_streaming(
            &self.res,
            &self.pack,
            &self.options,
            &self.settings,
            &self.world_root,
            dim,
            self.level_shapes.get(dim.id()),
            horizon_world::worldgen::decoration::DecorationSeeds::salted(
                seed,
                self.levels.feature_seed_salt(),
            ),
            self.levels.structure_seed_salt(),
            &self.level.enabled_features,
            biomes,
            super::world_loading::LevelSource::Additional(generate.as_ref()),
            Some(&self.save),
            &alias,
            self.level.world_gen_settings.as_ref(),
            (self.levels.startup_mod_tickets.as_ref())
                .filter(|(level, _)| *level == dim)
                .map(|(_, records)| records.as_slice()),
        )?;
        save.install_profession_snapshot(self.stations().professions.clone());
        self.share_emergency(&streaming);
        if let Some(terrain) = &locator {
            terrain.set_mob_maps(self.mob_map_snapshot());
            if let Some(registries) = self.spawn_registry_snapshot() {
                terrain.set_spawn_registries(registries);
            }
        }
        let mut world = Game::world_for_mods(self.res.facts().air, seed);
        world.attachments = save.load_attachments();
        world.shape = self.level_shapes.get(dim.id());
        world.set_alias(alias);
        world.generator_type = Some(generator_type);
        world.fast_lava = self.dimension_type_of(dim).fast_lava;
        world.infiniburn = Some(self.resolve_level_infiniburn(self.dimension_type_of(dim)));
        world.golem_heads = Some(self.resolve_golem_heads());
        let tickets = ChunkTickets::with_saved_portal(save.load_portal_tickets())
            .with_travel_only_tickets(self.exploits.disable_vanilla_chunk_loaders);
        // The level's alias reaches its ticks at once, before a level-load handler schedules any.
        let mut block_ticks = self.levels.new_ticks(seed as i32);
        block_ticks.set_alias(world.chunks.alias().clone());
        Ok(Parked {
            world,
            streaming,
            locator,
            save,
            block_ticks,
            tick_chunks: Default::default(),
            tickets,
            terrain_tiers: Default::default(),
            random_tick_sections: Default::default(),
            postprocess_ready: Default::default(),
            level_events: Vec::new(),
            portals: Default::default(),
            gateways: Default::default(),
            falling: Default::default(),
            paintings: Default::default(),
            item_frames: Default::default(),
            armor_stands: Default::default(),
            cushions: Default::default(),
            others: Default::default(),
            fangs: Default::default(),
            boats: Default::default(),
            carts: Default::default(),
            jukebox_sounds: HashMap::new(),
            bolts: Vec::new(),
            crystals: Default::default(),
            dragon: Default::default(),
            breath_clouds: Default::default(),
            tridents: Default::default(),
            rockets: Default::default(),
            ominous_spawners: Default::default(),
            tnts: Default::default(),
            tick_restarts: Default::default(),
            general: Default::default(),
            hoppers: Default::default(),
            mobs: Default::default(),
            knot_ids: HashMap::new(),
            knots: Default::default(),
            projectiles: Default::default(),
            dropped: Default::default(),
            orbs: Default::default(),
            orb_grid: Default::default(),
            persist: Default::default(),
            lectern_pulses: Vec::new(),
            lid_openers: HashMap::new(),
            lan_events: Vec::new(),
            lan_block_events: Vec::new(),
            lan_entity_events: Vec::new(),
            lan_critical_hits: Vec::new(),
            lan_states: Default::default(),
            mob_players: Default::default(),
            anims: Default::default(),
            raiding: Default::default(),
            sculk: Default::default(),
            creaking: Default::default(),
            spawn_scratch: Default::default(),
            idle: 0,
            closing: false,
            border: self.load_border(dim),
            border_sent: None,
            sleep_seen: (0, 0),
        })
    }

    /// `MinecraftServer.prepareLevels` activates every level's saved tickets:
    /// a level holding saved `PORTAL` tickets, `/forceload` chunks or
    /// registered native-mod chunk tickets opens with the world so its
    /// `level_load` and `validate_tickets` hooks fire, `prepare_levels` loads
    /// the surviving chunks, and the level ticks while they hold it
    /// (`shouldKeepDimensionActive`).
    pub(super) fn open_saved_portal_levels(&mut self) -> Result<()> {
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        let back = self.dim;
        for dim in Dim::all() {
            if dim == back || self.levels.parked.contains_key(&dim) {
                continue;
            }
            let save = SaveDir::new(
                horizon_client::save::dimension_dir(&self.world_root, dim.id()),
                self.level_shapes.get(dim.id()),
            );
            let (active, records) =
                save.startup_mod_tickets(|id| mod_api::TicketController::from_id(id).is_some());
            let portal = !save.load_portal_tickets().is_empty();
            if !active && !portal && save.load_forced_chunks().is_empty() {
                continue;
            }
            self.levels.startup_mod_tickets = records.map(|records| (dim, records));
            let opened = self.enter_level(dim);
            self.levels.startup_mod_tickets = None;
            // Opening can fail only before the swap. A built-in level with portal
            // tickets must open; any other is left on disk for a later retry
            // without blocking healthy levels.
            if let Err(error) = opened {
                if portal && matches!(dim, Dim::Overworld | Dim::Nether | Dim::End) {
                    return Err(error);
                }
                log::error!("could not open {} for saved tickets: {error}", dim.id());
                continue;
            }
            self.enter_level(back)?;
        }
        Ok(())
    }

    /// `MinecraftServer.prepareLevels`: before the first tick, the chunks the
    /// open levels' restored tickets hold (forced chunks, `PORTAL` tickets, a
    /// native mod's) are loaded (`ChunkLoadCounter`). The first tick then finds
    /// them ticking and unpacks their saved block and fluid ticks at the game
    /// time they were saved at (`startTickingChunk`), not at whichever tick
    /// they finish streaming in.
    ///
    /// Every open level with saved tickets submits its work up front and is
    /// pumped concurrently on the shared worker pool (matching vanilla's
    /// single `ChunkLoadCounter` across `this.levels.values()`), with its
    /// player-view radius temporarily disabled (`-1`) so startup never generates
    /// an unrequested `render_distance` circle around `(0, 0)`.
    pub(super) fn prepare_levels(&mut self) -> Result<()> {
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        struct Pending {
            dim: Dim,
            portal: Vec<((i32, i32), i32)>,
            saved_radius: i32,
        }
        let deadline = Instant::now() + Duration::from_secs(600);
        let back = self.dim;
        let mut dims = vec![back];
        for dim in [Dim::Overworld, Dim::Nether, Dim::End] {
            if dim != back && self.levels.parked.contains_key(&dim) {
                dims.push(dim);
            }
        }
        let mut extra_dims: Vec<Dim> = self
            .levels
            .parked
            .keys()
            .copied()
            .filter(|dim| !dims.contains(dim))
            .collect();
        extra_dims.sort_by_key(|dim| dim.id());
        dims.extend(extra_dims);

        let mut crashed = false;
        let mut pending = Vec::new();
        for dim in dims {
            self.enter_level(dim)?;
            let portal = self.portal_ticket_areas();
            if self.streaming.forced.is_empty() && portal.is_empty() {
                self.update_chunk_tickets();
                continue;
            }
            // A `PORTAL` ticket's chunks are streamed as an area of their own (the
            // network tick does it, which hasn't run yet), whose chunks out to its
            // radius can become ticking chunks: those are waited for.
            for area in &portal {
                if !self.streaming.extra.contains(area) {
                    self.streaming.extra.push(*area);
                }
            }
            let saved_radius = self.streaming.radius;
            self.streaming.radius = -1;
            self.update_chunk_tickets();
            if self.ticket_chunks_ready(&portal) {
                self.streaming.radius = saved_radius;
                continue;
            }
            if self.stopped_by_a_crash() {
                log::warn!("Horizon: a worker panicked while the world was loading");
                self.streaming.radius = saved_radius;
                crashed = true;
                break;
            }
            self.update_world();
            pending.push(Pending {
                dim,
                portal,
                saved_radius,
            });
        }

        while !crashed && !pending.is_empty() {
            if self.stopped_by_a_crash() {
                log::warn!("Horizon: a worker panicked while the world was loading");
                break;
            }
            if Instant::now() >= deadline {
                log::warn!("Horizon: the chunks of the saved tickets did not load");
                break;
            }
            if pending.len() == 1 {
                let dim = pending[0].dim;
                self.enter_level(dim)?;
                self.streaming.wait(Duration::from_millis(5));
                self.update_world();
                self.update_chunk_tickets();
                if self.ticket_chunks_ready(&pending[0].portal) {
                    self.streaming.radius = pending[0].saved_radius;
                    pending.clear();
                }
                continue;
            }
            if !pending.iter().any(|level| self.level_has_done(level.dim)) {
                if !pending.iter().any(|level| level.dim == self.dim) {
                    self.enter_level(pending[0].dim)?;
                }
                self.streaming.wait(Duration::from_millis(1));
            }
            let any_done = pending.iter().any(|level| self.level_has_done(level.dim));
            let mut still_pending = Vec::with_capacity(pending.len());
            for level in pending {
                if any_done && !self.level_has_done(level.dim) {
                    still_pending.push(level);
                    continue;
                }
                self.enter_level(level.dim)?;
                self.update_world();
                self.update_chunk_tickets();
                if self.ticket_chunks_ready(&level.portal) {
                    self.streaming.radius = level.saved_radius;
                } else {
                    still_pending.push(level);
                }
            }
            pending = still_pending;
        }

        for level in pending {
            self.enter_level(level.dim)?;
            self.streaming.radius = level.saved_radius;
        }
        if self.dim != back {
            self.enter_level(back)?;
        }
        Ok(())
    }

    fn level_has_done(&self, dim: Dim) -> bool {
        if dim == self.dim {
            self.streaming.has_done()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|parked| parked.streaming.has_done())
        }
    }

    /// Whether every chunk the level's saved tickets make block ticking is a
    /// ticking chunk (lit, with its neighbours loaded).
    fn ticket_chunks_ready(&self, portal: &[((i32, i32), i32)]) -> bool {
        // A capped portal no longer contributes any ticking chunks below.
        // Wait for its own FULL destination before announcing server readiness.
        if self.exploits.disable_vanilla_chunk_loaders
            && self.tickets.timed_tickets().any(|ticket| {
                ticket.level < i32::from(horizon_client::ticket_levels::FULL)
                    && !self.world.chunks.get(&ticket.chunk).is_some_and(|c| c.lit)
            })
        {
            return false;
        }
        // Forced chunks are checked two chunks out (their ticket block ticks one).
        let levels = self.tickets.levels();
        self.streaming
            .forced
            .iter()
            .map(|&c| (c, 2))
            .chain(portal.iter().copied())
            .all(|((cx, cz), reach)| {
                (cz - reach..=cz + reach).all(|z| {
                    (cx - reach..=cx + reach).all(|x| {
                        !levels.loaded_ticking(x, z) || super::ticking_chunk(&self.world, x, z)
                    })
                })
            })
    }

    /// Exchange the level in place with `p`.
    fn swap_level(&mut self, p: &mut Parked) {
        use std::mem::swap;
        swap(&mut self.world, &mut p.world);
        // The carrier first-use gate belongs to the world, not the
        // level: a level swap keeps it.
        self.world.carrier_data_existed_at_open = p.world.carrier_data_existed_at_open;
        swap(&mut self.streaming, &mut p.streaming);
        let mut locator = self.end.locator();
        swap(&mut locator, &mut p.locator);
        self.end.set_locator(locator);
        self.share_spawn_conditions();
        swap(&mut self.save, &mut p.save);
        swap(&mut self.block_ticks, &mut p.block_ticks);
        swap(&mut self.tick_chunks, &mut p.tick_chunks);
        swap(&mut self.tickets, &mut p.tickets);
        swap(&mut self.terrain_tiers, &mut p.terrain_tiers);
        swap(&mut self.random_tick_sections, &mut p.random_tick_sections);
        swap(&mut self.postprocess_ready, &mut p.postprocess_ready);
        swap(&mut self.level_events, &mut p.level_events);
        swap(&mut self.portals.level, &mut p.portals);
        swap(&mut self.end.travel, &mut p.gateways);
        swap(&mut self.falling, &mut p.falling);
        swap(&mut self.paintings, &mut p.paintings);
        swap(&mut self.item_frames, &mut p.item_frames);
        swap(&mut self.armor_stands, &mut p.armor_stands);
        swap(&mut self.cushions, &mut p.cushions);
        swap(&mut self.others, &mut p.others);
        swap(&mut self.fangs, &mut p.fangs);
        swap(&mut self.boats, &mut p.boats);
        swap(&mut self.carts, &mut p.carts);
        swap(&mut self.jukebox_sounds, &mut p.jukebox_sounds);
        swap(&mut self.bolts, &mut p.bolts);
        swap(&mut self.crystals, &mut p.crystals);
        swap(&mut self.dragon, &mut p.dragon);
        swap(&mut self.breath_clouds, &mut p.breath_clouds);
        swap(&mut self.tridents, &mut p.tridents);
        swap(&mut self.rockets, &mut p.rockets);
        swap(&mut self.ominous_spawners, &mut p.ominous_spawners);
        swap(&mut self.tnts, &mut p.tnts);
        swap(&mut self.ordered.restarts, &mut p.tick_restarts);
        swap(&mut self.hoppers, &mut p.hoppers);
        swap(&mut self.mobs, &mut p.mobs);
        swap(&mut self.knot_ids, &mut p.knot_ids);
        swap(&mut self.resident_entities.knots, &mut p.knots);
        swap(&mut self.resident_entities.general, &mut p.general);
        swap(&mut self.creatures.projectiles, &mut p.projectiles);
        swap(&mut self.dropped, &mut p.dropped);
        swap(&mut self.orbs, &mut p.orbs);
        swap(&mut self.orb_grid, &mut p.orb_grid);
        swap(&mut self.persist, &mut p.persist);
        swap(&mut self.lectern_pulses, &mut p.lectern_pulses);
        swap(&mut self.lid_openers, &mut p.lid_openers);
        swap(&mut self.lan_events, &mut p.lan_events);
        swap(&mut self.lan_block_events, &mut p.lan_block_events);
        swap(&mut self.lan_entity_events, &mut p.lan_entity_events);
        swap(&mut self.lan_critical_hits, &mut p.lan_critical_hits);
        let (a, b) = (&mut self.be_anims, &mut p.anims);
        swap(&mut a.chests, &mut b.chests);
        swap(&mut a.books, &mut b.books);
        swap(&mut a.shulkers, &mut b.shulkers);
        swap(&mut a.bells, &mut b.bells);
        swap(&mut a.conduits, &mut b.conduits);
        swap(&mut a.skulls, &mut b.skulls);
        swap(&mut a.pots, &mut b.pots);
        swap(&mut a.gateways, &mut b.gateways);
        swap(&mut a.gateway_servers, &mut b.gateway_servers);
        swap(&mut a.conduit_servers, &mut b.conduit_servers);
        self.raiding.swap_level(&mut p.raiding);
        self.sculk.swap_level(&mut p.sculk);
        self.creaking.swap_level(&mut p.creaking);
        swap(&mut self.spawn_scratch, &mut p.spawn_scratch);
        swap(&mut self.border, &mut p.border);
        swap(&mut self.sleep_seen, &mut p.sleep_seen);
        // What only the client draws starts over.
        self.clear_client_particles();
        self.native_camera_frame = None;
    }

    /// Put `target`'s level in place, opening it first if it is not loaded.
    /// The level that was in place is kept with the others; the shared
    /// clock and weather go with the swap.
    pub(super) fn enter_level(&mut self, target: Dim) -> Result<()> {
        // A client holds no levels.
        if self.options.execution_role.is_client() {
            return Ok(());
        }
        if target != self.dim {
            let (mut p, opened) = match self.levels.parked.remove(&target) {
                // A level in use is not on its way out: a close it had started is abandoned,
                // and only the writes it queued before still land.
                Some(mut p) => {
                    p.closing = false;
                    (p, false)
                }
                None => (self.open_level(target)?, true),
            };
            p.world.game_time = self.world.game_time;
            // The level's day time is its default clock's; a level without one follows the
            // Overworld's.
            let clock = self.level_clock_name(target);
            p.world.day_time = self.switch_clock(&clock);
            // Keep the early refresh for level-open hooks. A parked level needs only
            // the refresh after the swap below.
            if opened {
                self.sync_hub_clocks();
            }
            p.world.end_clock = self.world.end_clock;
            p.world.weather = self.world.weather;
            // The game rules and the difficulty are the server's, not a
            // level's: natural regeneration holds in every dimension.
            p.world.health_rules = self.world.health_rules;
            // The sculk tables' watched blocks are built once per game.
            p.world.watched = std::mem::take(&mut self.world.watched);
            self.swap_level(&mut p);
            // The tracked entities go with their level: a level's moves, read before its tick
            // describes its entities again, would otherwise meet the last level's (the anticheat
            // missed the boat under a player while anyone was in another dimension).
            let states = self.lan.as_mut().map(|h| &mut h.states);
            if let Some(states) = states {
                std::mem::swap(states, &mut p.lan_states);
            }
            if let Some(h) = self.lan.as_mut() {
                std::mem::swap(&mut h.border_sent, &mut p.border_sent);
                // A level's mob pass forgets the players of mobs it does not have.
                std::mem::swap(&mut h.mob_players, &mut p.mob_players);
            }
            p.idle = 0;
            let left = std::mem::replace(&mut self.dim, target);
            self.levels.parked.insert(left, p);
            // Switch the hub's active dimension before `apply_settings()` so
            // `dedicated_streaming_radius()` checks guests in `target`, not `left`.
            if let Some(h) = self.lan.as_mut() {
                h.hub.set_dimension(target.id());
            }
            if opened {
                // The new streaming's radius and meshing options.
                self.apply_settings();
                // ServerLevel's constructor reads the level's raids.
                self.read_raids();
                self.native_level_opened(target);
            }
        } else if let Some(h) = self.lan.as_mut() {
            h.hub.set_dimension(target.id());
            // The level entered brings its own chunk alias to entity tracking.
            h.hub.level_alias = self.world.chunks.alias().clone();
        }
        let level = self.level(target.id());
        if let Some(h) = self.lan.as_mut()
            && let Some(level) = level
        {
            h.hub.encoder.mod_level = level;
        }
        self.sync_hub_clocks();
        Ok(())
    }

    /// Follow the direct mount of a travelling player through complete source objects.
    /// A later player in the same travelling stack finds no source root: the first
    /// arrival already moved it, keeping every id that the guests' mounts name.
    pub(super) fn parked_vehicle_root(&self, from: Dim, mut id: u32) -> Option<u32> {
        let p = self.levels.parked.get(&from)?;
        for _ in 0..=p.mobs.len() + p.persist.off_level.len() + 1 {
            let mob = p
                .mobs
                .iter()
                .find(|m| m.id == id)
                .or_else(|| {
                    p.persist
                        .off_level
                        .get(&id)
                        .and_then(persist::OffLevel::as_mob)
                })
                .filter(|m| !m.removed);
            if let Some(parent) = mob.and_then(|m| m.extra.mount) {
                id = parent;
                continue;
            }
            let present = mob.is_some()
                || p.boats.iter().any(|b| b.id == id)
                || p.carts.iter().any(|c| c.id == id);
            let removed = p.persist.removals.iter().chain(p.persist.destroying_vehicles.iter()).any(|target| matches!(
                target, commands::Target::Mob(n) | commands::Target::Boat(n) | commands::Target::Cart(n) if *n == id
            ));
            return (present && !removed).then_some(id);
        }
        None
    }

    /// Move the source tree's object memory and take its Mob descendants in
    /// canonical postorder. The caller owns the extracted root and admits it last.
    /// Transfer removal preserves lifetimes; residency is decided in the destination.
    pub(super) fn move_entity_memory(&mut self, from: Dim, root: u32) -> Vec<Mob> {
        let Some(p) = self.levels.parked.get_mut(&from) else {
            return Vec::new();
        };
        let mut edges: Vec<_> = p
            .mobs
            .iter()
            .chain(
                p.persist
                    .off_level
                    .values()
                    .filter_map(persist::OffLevel::as_mob),
            )
            .filter(|mob| !mob.removed)
            .map(|mob| (mob.extra.mount, mob.extra.vehicle_order, mob.id))
            .collect();
        edges.sort_by_key(|&(_, order, id)| (order, id));
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (parent, _, id) in edges {
            if let Some(parent) = parent {
                children.entry(parent).or_default().push(id);
            }
        }
        let mut pending = vec![(root, false)];
        let mut seen = std::collections::HashSet::new();
        let mut ordered = Vec::new();
        while let Some((id, done)) = pending.pop() {
            if done {
                ordered.push(id);
            } else if seen.insert(id) {
                pending.push((id, true));
                if let Some(riders) = children.get(&id) {
                    pending.extend(riders.iter().rev().map(|&rider| (rider, false)));
                }
            }
        }
        let mut moved = Vec::new();
        for id in ordered {
            p.persist.move_object_to(id, &mut self.persist);
            if let Some(conn) = p.mob_players.remove(&id)
                && let Some(host) = self.lan.as_mut()
            {
                host.mob_players.insert(id, conn);
            }
            if id == root {
                continue;
            }
            if let Some(state) = p.portals.entities.remove(&id) {
                self.portals.level.entities.insert(id, state);
            }
            let mob = if let Some(index) = p.mobs.iter().position(|m| m.id == id) {
                Some(p.mobs.remove_for_transfer(index))
            } else {
                // Boats and carts are only roots, which the caller takes.
                match p.persist.off_level.remove(&id) {
                    Some(persist::OffLevel::Mob(mob)) => Some(mob),
                    _ => None,
                }
            };
            if let Some(mut mob) = mob {
                mob.join = horizon_client::join_seq::JoinSeq::UNJOINED;
                moved.push(mob);
            }
        }
        moved
    }

    /// An already-owned body changes level, never construction identity.
    /// `PersistentEntitySectionManager.addEntityUuid` decides its residency:
    /// a body whose UUID an earlier arrival took is retained off-level.
    pub(super) fn admit_transferred_object(&mut self, mut object: persist::OffLevel) {
        let id = match &mut object {
            persist::OffLevel::Mob(mob) => {
                self.rebind_transferred_entity(mob.id, mob);
                mob.id
            }
            persist::OffLevel::Boat(boat) => {
                self.rebind_transferred_entity(boat.id, boat);
                boat.id
            }
            persist::OffLevel::Cart(cart) => {
                self.rebind_transferred_entity(cart.id, cart);
                cart.id
            }
        };
        self.journal_arrival(id);
        if self.uuid_admission_refused(self.persist.uuids.get(&id).copied()) {
            self.persist.off_level.insert(id, object);
            return;
        }
        match object {
            persist::OffLevel::Mob(mob) => self.mobs.push(mob),
            persist::OffLevel::Boat(boat) => self.boats.push(boat),
            persist::OffLevel::Cart(cart) => self.carts.push(cart),
        }
    }

    /// Far terrain for a client in `dim`: the level in place may be another
    /// one, the server ticking its levels in turn.
    pub(super) fn lod_source_in(
        &self,
        dim: Dim,
    ) -> Option<Arc<dyn horizon_client::streaming::LodSource>> {
        if dim == self.dim {
            return Some(self.streaming.lod_source());
        }
        let parked = self.levels.parked.get(&dim)?;
        Some(parked.streaming.lod_source())
    }

    /// The save of `dim`'s level, open in place or parked.
    pub(super) fn save_in(&self, dim: Dim) -> Option<Arc<SaveDir>> {
        if dim == self.dim {
            return Some(self.save.clone());
        }
        Some(self.levels.parked.get(&dim)?.save.clone())
    }

    /// Put `dim`'s level in place for a command whose source is there
    /// (`execute in`, `execute at` a player in another level), opening it if
    /// nobody is in it; returns the level to put back afterwards. Only a
    /// server holds other levels.
    pub(super) fn enter_command_level(&mut self, dim: Dim) -> Option<Dim> {
        if self.options.execution_role.is_client() || dim == self.dim {
            return None;
        }
        // A region's game holds its part of one level: a command that names another level (`execute in`) runs
        // here and sends its players there as a hand-off (`teleport_across`).
        if self.regions.link.is_some() || self.regions.worker {
            return None;
        }
        let back = self.dim;
        match self.enter_level(dim) {
            Ok(()) => Some(back),
            Err(e) => {
                log::error!("could not open {}: {e}", dim.id());
                None
            }
        }
    }
}
