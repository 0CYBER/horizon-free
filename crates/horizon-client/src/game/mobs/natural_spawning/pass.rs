impl Game<'_> {
    /// `EntityTypeTest.forExactClass` counts intersections, not centres.
    /// Woods share one class for ordinary boats and another for chest boats.
    /// The two kinds of bamboo raft each have their own class.
    fn spawner_non_mobs(&self, id: &str, bounds: Aabb) -> usize {
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};

        if let Some((wood, chest)) = super::boats::any_boat_wood(id) {
            return self
                .boats
                .iter()
                .filter(|boat| {
                    boat.chest == chest
                        && (boat.wood.as_ref() == "bamboo") == (wood == "bamboo")
                        && boat.bounds().intersects(bounds)
                })
                .count();
        }
        let mut lists = entity_lists_of!(self);
        lists.mobs = &[];
        lists.boats = &[];
        let mut count = 0;
        for_each_entity!(lists, entity => {
            if !entity.is_removed() && entity.bounds().intersects(bounds) && entity.native_type() == id {
                count += 1;
            }
        });
        // The dragon, hanging entities and other separately stored families.
        // level_entity omits the dragon's parts, whose type is the parent's.
        let dimensions = self.registered_entity_dimensions(id);
        let separate = self
            .entity_ids_off_walk()
            .filter_map(|key| self.level_entity(key as i32))
            .filter(|&target| self.target_type(target) == id)
            .filter_map(|target| {
                self.selector_target_bounds(target).or_else(|| {
                    let [x, y, z] = self.target_position(target)?;
                    let [w, h] = dimensions?;
                    Some(spawn_selection::spawn_box(x, y, z, w, h))
                })
            })
            .filter(|b| b.intersects(bounds))
            .count();
        count + separate
    }
}
/// Every entity type with a spawn cost in some biome, each once.
fn spawn_cost_types(biomes: &horizon_client::biome::Biomes) -> Vec<&str> {
    let mut types: Vec<&str> = Vec::new();
    for t in biomes.list.iter().flat_map(|b| b.spawn_costs.keys()) {
        if !types.contains(&t.as_str()) {
            types.push(t);
        }
    }
    types
}
impl<'a> Game<'a> {
    /// The natural spawning policy of the level `dimension`: `server.toml`'s
    /// `[entities.spawn_limits]` (vanilla when unset) until a mod sets one.
    pub(super) fn spawn_policy(&self, dimension: mod_api::DimensionKey) -> SpawnPolicy {
        self.spawn_policies
            .get(&dimension)
            .copied()
            .unwrap_or_else(SpawnPolicy::server_default)
    }
    /// What a level reads of the game besides its world view.
    pub(super) fn spawn_host(&self) -> SpawnHost<'_> {
        let data = self.finalize_spawn_data();
        SpawnHost {
            biome_zoom: self.streaming.biome_zoom,
            overworld_clock: self.named_clock_time("minecraft:overworld"),
            border: self.border.geometry(),
            mob_types: self.res.mob_types(),
            spawn_mob_types: self.res.spawn_mob_types(),
            structure_spawns: &self.structure_spawns,
            locator: self.end.locator(),
            // The world spawn point lives in the overworld.
            respawn: (self.dim == Dim::Overworld)
                .then_some(self.level.spawn)
                .flatten()
                .map(|s| {
                    [
                        s[0].floor() as i32,
                        s[1].floor() as i32,
                        s[2].floor() as i32,
                    ]
                }),
            spawn_mobs: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS),
            spawning_monsters: self.spawning_monsters(),
            registries: data.registries,
            enchantments: data.enchantments,
            items: data.items,
            camel_husk_size: data.camel_husk_size,
        }
    }
    pub(super) fn natural_level(&self) -> GameLevel<'_, 'a> {
        // The players are listed when the level first reads them: a trial spawner builds this level
        // every tick and reads them only to spawn, and a list of thousands of players per spawner per tick
        // was most of the block entities' tick. The level holds the game immutably, so they are the same
        // whenever they are listed.
        let players: LazyList<'_, LevelPlayer> =
            std::cell::LazyCell::new(Box::new(move || self.level_players()));
        let nearest: LazyList<'_, [f64; 3]> = std::cell::LazyCell::new(Box::new(move || {
            // Natural spawning's exclusion radius follows its anchors. The general
            // player list above is also used by trial spawners and stays real-only.
            self.level_players_iter()
                .chain(self.fake_level_players(|p| p.natural_spawning))
                .filter(|p| !p.spectator)
                .map(|p| [p.position.x, p.position.y, p.position.z])
                .collect()
        }));
        GameLevel {
            game: self,
            host: self.spawn_host(),
            shared_boxes: None,
            shared_squares: None,
            shared_chickens: None,
            w: self.mob_world_base(&[]),
            players,
            nearest,
            player_squares: Default::default(),
            pending: Default::default(),
            pending_ids: Default::default(),
            spawned: Default::default(),
            rides: Default::default(),
            provisional: Default::default(),
            boxes: Default::default(),
            box_queries: Default::default(),
            last_chunk: Default::default(),
            last_zoom: Default::default(),
            group: Default::default(),
            costed: spawn_cost_types(world_biomes!(self)),
            spawner: None,
            spawner_active: None,
            checked: Default::default(),
        }
    }
    /// Gives a spawn pass's provisional mobs (the `u32::MAX - n` ids
    /// [`GameLevel`] hands out) their real ids in order, rewrites the mount
    /// and rider links that reference them, and seats chicken jockeys on the
    /// chickens already in the level. The old→new map comes back for the
    /// pass's events.
    pub(super) fn resolve_spawn_ids(
        &mut self,
        mut groups: [&mut [Mob]; 2],
        rides: &[(u32, u32)],
    ) -> HashMap<u32, u32> {
        let mut links: HashMap<u32, u32> = HashMap::new();
        for group in groups.iter_mut() {
            for mob in group.iter_mut() {
                self.next_entity += 1;
                links.insert(mob.id, self.next_entity);
                mob.id = self.next_entity;
            }
        }
        for group in groups.iter_mut() {
            for mob in group.iter_mut() {
                if let Some(m) = mob.extra.mount.as_mut()
                    && let Some(&id) = links.get(m)
                {
                    *m = id;
                }
                if let Some(m) = mob.extra.rider.as_mut()
                    && let Some(&id) = links.get(m)
                {
                    *m = id;
                }
            }
        }
        for (chicken, rider) in rides {
            let rider = links.get(rider).copied().unwrap_or(*rider);
            if let Some(c) = self.mobs.iter_mut().find(|m| m.id == *chicken) {
                c.extra.jockey = true;
                c.extra.rider = Some(rider);
            }
        }
        links
    }
    /// Adds the mobs a spawn pass created: ids and the links that need them
    /// (finalizeSpawn's mounts ride by id, and its chickens carry their
    /// zombie). Every mob arrives with a provisional id; real ones are
    /// assigned in spawn order and the links rewritten.
    pub(super) fn add_spawned(
        &mut self,
        pending: Vec<Mob>,
        created: Vec<Mob>,
        rides: Vec<(u32, u32)>,
        persistent: bool,
    ) {
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut pending = pending;
        let mut created = created;
        for m in pending.iter_mut() {
            m.persistent = persistent;
        }
        self.resolve_spawn_ids([&mut pending, &mut created], &rides);
        for mob in pending {
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, true);
        }
        for mob in created {
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, true);
        }
    }
    /// Players participating in level simulation, including ordinary spectators.
    /// View-only staff still appear in the plugin roster (`level_player_uuids`).
    pub(super) fn level_players(&self) -> Vec<LevelPlayer> {
        self.level_players_iter().collect()
    }
    /// `level_players` one at a time, without collecting them.
    pub(super) fn level_players_iter(&self) -> impl Iterator<Item = LevelPlayer> + '_ {
        self.local_level_player()
            .into_iter()
            .chain(self.level_guests().map(LevelPlayer::guest))
    }
    /// A mod opts a bot into each simulation query independently. Ordinary
    /// player lists, mob AI and network queries never see these extra positions.
    pub(super) fn fake_level_players(
        &self,
        include: fn(mod_api::FakePlayerPresence) -> bool,
    ) -> impl Iterator<Item = LevelPlayer> + '_ {
        self.lan
            .iter()
            .flat_map(|h| h.present_fakes_in(&h.hub.config.dimension))
            .filter(move |p| self.lan_acting != Some(p.conn) && include(p.presence))
            .map(|p| p.player)
    }
    fn local_level_player(&self) -> Option<LevelPlayer> {
        if self.current_staff_vanished() {
            return None;
        }
        self.player_view().map(|p| LevelPlayer {
            uuid: horizon_client::lan::playerdata::ints_uuid(p.uuid),
            position: p.position,
            bounds: p.bounds,
            alive: p.alive,
            creative: p.creative,
            spectator: p.spectator,
        })
    }
    /// The UUIDs of the players in level `dimension`, for a query that only
    /// names them, including view-only staff. A parked level has only its guests.
    pub(super) fn level_player_uuids<'s>(
        &'s self,
        dimension: &'s str,
    ) -> impl Iterator<Item = u128> + 's {
        let local = (dimension == self.dim.id() && self.player.is_some() && !self.lan_acting_fake)
            .then(|| horizon_client::lan::playerdata::ints_uuid(self.acting_uuid()));
        local
            .into_iter()
            .chain(self.guests_placed_in(dimension).map(|g| g.uuid))
    }
    /// The guests in the level in place, past the acting one: `player_view`
    /// already reads that guest's live body, and its record lags behind it.
    fn level_guests(&self) -> impl Iterator<Item = &horizon_client::lan::guest::Guest> + '_ {
        self.lan
            .iter()
            .flat_map(|h| self.guests_placed_in(&h.hub.config.dimension))
            .filter(|g| !self.staff_vanished(g.uuid))
    }
    /// The guests placed in level `dimension`, past the acting one.
    fn guests_placed_in<'s>(
        &'s self,
        dimension: &'s str,
    ) -> impl Iterator<Item = &'s horizon_client::lan::guest::Guest> + 's {
        self.lan.iter().flat_map(move |h| {
            h.hub
                .guests
                .iter()
                .filter(move |g| g.placed_in(dimension) && self.lan_acting != Some(g.conn))
        })
    }
    /// `Level.hasNearbyAlivePlayer` before a level is built for the spawn
    /// code: what a spawner asks first, every tick.
    pub(super) fn alive_player_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        if self
            .local_level_player()
            .is_some_and(|p| p.alive_near(x, y, z, range))
        {
            return true;
        }
        // `level_guests`, with the distance asked first: every spawner asks every tick, and
        // nearly every guest is too far, which needs no level name compared.
        self.lan.as_ref().is_some_and(|h| {
            h.hub.guests.iter().any(|g| {
                let [px, py, pz] = g.position;
                (range < 0.0
                    || (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2) < range * range)
                    && !g.dead
                    && !g.spectator()
                    && g.placed_in(&h.hub.config.dimension)
                    && self.lan_acting != Some(g.conn)
                    && !self.staff_vanished(g.uuid)
            })
        }) || self
            .fake_level_players(|p| p.spawners)
            .any(|p| p.alive_near(x, y, z, range))
    }
    /// The players that anchor spawning, including bots opted in by a mod.
    /// Spectators follow `spectatorsGenerateChunks` (`ChunkMap.skipPlayer`).
    pub(super) fn spawning_players(&self) -> Vec<LevelPlayer> {
        let mut players = self.level_players();
        // Remove fake identities before adding the opted-in ones in this level.
        if let Some(h) = self.lan.as_ref() {
            let fake: Vec<u128> = h
                .hub
                .guests
                .iter()
                .filter(|g| g.is_fake())
                .map(|g| g.uuid)
                .collect();
            skip_fakes(&mut players, &fake);
        }
        // A bot on a resident region's ground is counted by that region alone.
        players.extend(
            self.fake_level_players(|p| p.natural_spawning)
                .filter(|p| !self.chunk_owned_elsewhere(SpawnScratch::chunk(p))),
        );
        skip_spectators(
            &mut players,
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS),
        );
        players
    }
    /// `ChunkMap.collectSpawningChunks`: the natural spawn chunk counter's
    /// chunks (`getSpawnCandidateChunks`) that are ticking and within 128
    /// blocks of a non-spectator, or held by a mod ticket that forces natural
    /// spawning (NeoForge's `shouldForceNaturalSpawning`). Also returns how
    /// many chunks the counter holds (`getNaturalSpawnChunkCount`).
    pub(super) fn spawning_chunks(
        &self,
        players: &[LevelPlayer],
        scratch: &mut SpawnScratch,
    ) -> i32 {
        let tickets = self.streaming.mod_tickets();
        let levels = self.tickets.levels();
        scratch.collect(
            players,
            |chunk| {
                if self.is_dedicated_server() {
                    tickets.forces_ordinary_spawning(chunk)
                } else {
                    tickets.forces_natural_spawning(chunk)
                }
            },
            |(cx, cz)| levels.loaded_ticking(cx, cz) && super::ticking_chunk(&self.world, cx, cz),
        )
    }
    /// The entities `NaturalSpawner.createState` looks at in the level in place: its mobs,
    /// then its general rows, each under its type's category. A general row is no `Mob`, so
    /// it is never persistent and adds to no player's local cap, as vanilla's own non-mob
    /// entities; a `Misc` one is skipped by the count itself.
    pub(super) fn natural_counted<'pass>(
        &'pass self,
        catalog: &'pass crate::game::general::GeneralTypeCatalog,
    ) -> Vec<Counted<'pass>> {
        let mobs = self.mobs.iter().map(|m| Counted {
            entity: &m.kind.id,
            category: Category::from_name(&m.kind.category),
            block: [
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ],
            is_mob: true,
            persistent: m.persistent || horizon_client::mobs::ai::requires_custom_persistence(m),
        });
        let general = self.resident_entities.general.rows.iter().map(|row| {
            use mod_api::MobCategory as M;
            let category = match crate::game::general::mob_category(catalog.category(row.type_slot))
            {
                M::Monster => Category::Monster,
                M::Creature => Category::Creature,
                M::WaterCreature => Category::WaterCreature,
                _ => Category::Misc,
            };
            Counted {
                entity: catalog.key(row.type_slot),
                category,
                block: [
                    row.position.x.floor() as i32,
                    row.position.y.floor() as i32,
                    row.position.z.floor() as i32,
                ],
                is_mob: false,
                persistent: false,
            }
        });
        mobs.chain(general).collect()
    }
    /// Whether `createState` counts an entity in chunk (`cx`, `cz`): a resident one. Vanilla's
    /// view distance ends at 32, so past it a chunk also needs the `FULL` loading level the
    /// level's tickets give (they stop at 32 too): the farther chunks kept for Horizon's longer
    /// render distance would fill the caps with mobs vanilla has unloaded (#19955).
    fn spawn_counted_chunk(&self) -> impl Fn(i32, i32) -> bool + '_ {
        let extended = self.settings.render_distance > 32;
        move |cx, cz| {
            self.world.chunks.contains_key(&(cx, cz))
                && (!extended
                    || self.tickets.loading_level(cx, cz) <= horizon_client::ticket_levels::FULL)
        }
    }
    /// The per-category counts `NaturalSpawner.createState` records in
    /// `lastSpawnState`, without building `GameLevel`, `PotentialCalculator`,
    /// or `LocalMobCapCalculator`. Used when `spawn_mobs` is off and no spawn
    /// attempts will read the full `SpawnState`.
    fn natural_category_counts(&self) -> [i32; 8] {
        let mut counts = [0i32; 8];
        let counted_chunk = self.spawn_counted_chunk();
        for m in &self.mobs {
            if m.persistent || horizon_client::mobs::ai::requires_custom_persistence(m) {
                continue;
            }
            let category = Category::from_name(&m.kind.category);
            if category == Category::Misc {
                continue;
            }
            let cx = (m.position.x.floor() as i32) >> 4;
            let cz = (m.position.z.floor() as i32) >> 4;
            if counted_chunk(cx, cz) {
                counts[category as usize] += 1;
            }
        }
        let catalog = crate::game::general::general_type_catalog();
        for row in &self.resident_entities.general.rows {
            use mod_api::MobCategory as M;
            let category = match crate::game::general::mob_category(catalog.category(row.type_slot))
            {
                M::Monster => Category::Monster,
                M::Creature => Category::Creature,
                M::WaterCreature => Category::WaterCreature,
                _ => Category::Misc,
            };
            if category == Category::Misc {
                continue;
            }
            let cx = (row.position.x.floor() as i32) >> 4;
            let cz = (row.position.z.floor() as i32) >> 4;
            if counted_chunk(cx, cz) {
                counts[category as usize] += 1;
            }
        }
        counts
    }
    /// `NaturalSpawner.createState` for a pass over the level in place, under
    /// its spawn limits (`SpawnPolicy`).
    pub(super) fn natural_spawn_state(
        &self,
        level: &GameLevel<'_, '_>,
        spawnable: i32,
        players: Vec<SpawnPlayer>,
        buffers: SpawnBuffers,
        counted: &[Counted],
    ) -> SpawnState {
        let chunk = self.spawn_counted_chunk();
        SpawnState::new_in(level, spawnable, players, buffers, counted, chunk)
            .with_limits(self.spawn_policy(self.dim.key()).limits)
    }
    /// The categories a pass over the level in place tries: none with the
    /// `spawn_mobs` rule off, else `getFilteredSpawningCategories` with the
    /// `spawn_monsters` rule, each category only on the ticks its level's
    /// `SpawnTicks` names (creatures every 400 ticks by default), and the
    /// level's spawn flags (`SpawnPolicy`) taking away.
    pub(super) fn natural_categories(&self, state: &SpawnState) -> Vec<Category> {
        let rules = &self.ui.rules;
        if !rules.bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS) {
            return Vec::new();
        }
        let policy = self.spawn_policy(self.dim.key());
        let mut categories = state.policy_categories(
            policy.flags,
            rules.bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS),
            true,
        );
        categories.retain(|&c| self.world.game_time % i64::from(policy.ticks.of(c)) == 0);
        categories
    }
    /// The tick's spawning phases in `ServerLevel.tick`'s order: the raids
    /// tick first (`this.raids.tick`), then the chunk source's
    /// (`getChunkSource().tick`): natural spawning, then the custom spawners
    /// of `ServerChunkCache.tickChunks`. A wave that lands this tick therefore
    /// joins before that tick's spawns, with the lower entity ids. Nothing spawns once the
    /// entity ids are exhausted (`entity_ids_exhausted`).
    pub(super) fn tick_spawners(&mut self) {
        // The counter is left alone here: no entity spawns until the world reopens, so no later
        // pass reads it (`SpawnScratch::track`).
        if self.entity_ids_exhausted() {
            return;
        }
        let from = self.lan_synced_from();
        horizon_client::spans::time("spawn_raids", || self.tick_raids());
        horizon_client::spans::time("spawn_natural", || self.spawn_natural());
        // ServerChunkCache.tickChunks: the custom spawners tick only with spawn_mobs.
        if self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        {
            horizon_client::spans::time("spawn_custom", || self.tick_custom_spawners());
        }
        self.lan_synced_since(from);
    }
    /// `ServerChunkCache.tickChunks`: the spawn state over the loaded mobs,
    /// the categories under their global caps (creatures every 400 ticks),
    /// then `tickSpawningChunk` in the shuffled spawning chunks of every
    /// player: inhabited time, then `spawnForChunk`.
    pub(super) fn spawn_natural(&mut self) {
        // `tickChunks` does nothing in a Debug world.
        if self.world_debug {
            return;
        }
        let mut laps = horizon_client::spans::laps();
        let players = self.spawning_players();
        let loaders = self.spawn_loader_monsters(&players);
        let mut scratch = std::mem::take(&mut self.spawn_scratch);
        if players.is_empty() {
            // The last player left: the counter drops the chunks it held for
            // them, as `ChunkMap.removePlayer` does.
            scratch.track(&players);
            self.spawn_scratch = scratch;
            return;
        }
        let spawnable = self.spawning_chunks(&players, &mut scratch);
        laps.lap("sn_candidates");
        for &key in &scratch.candidates {
            *self.world.inhabited.entry(key).or_insert(0) += 1;
        }
        laps.lap("sn_inhabited");
        // Util.shuffle, every pass: it draws from the level's random even when no
        // category may spawn.
        shuffle_spawning_chunks(&mut scratch.candidates, &mut self.world.random);
        laps.lap("sn_shuffle");
        let thundering = self.thundering_now();
        // `ServerChunkCache.tickChunks` still collects/shuffles spawning
        // chunks, advances inhabited time, ticks thunder, and refreshes
        // `lastSpawnState` when `spawn_mobs` (`RULE_DOMOBSPAWNING`) is off,
        // but uses an empty category list. Refresh the lightweight category
        // counts for the debug overlay and region census, and skip building
        // `GameLevel`, `Counted`, `SpawnPlayer`, `LocalMobCapCalculator`,
        // `PotentialCalculator`, and spawn attempts.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        {
            let last_state = (spawnable, self.natural_category_counts());
            if thundering {
                let levels = self.tickets.levels();
                let chunks: Vec<(i32, i32)> = scratch
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&(x, z)| levels.random_ticking(x, z))
                    .collect();
                self.thunder_pass(&chunks);
                laps.lap("sn_thunder");
            }
            self.spawn_counts.insert(self.dim, last_state);
            self.regions.last_caps = Some(last_state);
            self.spawn_scratch = scratch;
            return;
        }
        let mut random = std::mem::replace(
            &mut self.world.random,
            horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
        );
        let mut pending = Vec::new();
        let spawned_bolts_from = self.bolts.len();
        let mut cursor = 0usize;
        let mut rolled_current = false;
        let mut thunder_hit: Option<(i32, i32)> = None;
        let mut state: Option<SpawnState> = None;
        let mut categories = Vec::new();
        #[cfg(feature = "upstream-parallel-mobs")]
        let mut lanes: Option<usize> = None;
        #[cfg(feature = "upstream-parallel-mobs")]
        let mut parallel_pending_thunder = false;
        #[cfg(not(feature = "upstream-parallel-mobs"))]
        let lanes: Option<usize> = None;
        let mut last_state = (spawnable, [0i32; 8]);
        let (created, rides) = loop {
            let (created, rides) = {
                let level = self.natural_level();
                let state = match state.as_mut() {
                    Some(s) => s,
                    None => {
                        laps.lap("sn_level");
                        let catalog = crate::game::general::general_type_catalog();
                        let mut counted = self.natural_counted(&catalog);
                        if !self.streaming.compact_forced.is_empty() {
                            counted.retain(|e| loaders.player_counted(e));
                        }
                        scratch.spawn_players.clear();
                        scratch
                            .spawn_players
                            .extend(players.iter().map(|p| SpawnPlayer {
                                position: [p.position.x, p.position.y, p.position.z],
                                spectator: p.spectator,
                            }));
                        let spawn_players = std::mem::take(&mut scratch.spawn_players);
                        laps.lap("sn_materialize");
                        let buffers = std::mem::take(&mut scratch.spawn_buffers);
                        let mut s = self.natural_spawn_state(
                            &level,
                            spawnable,
                            spawn_players,
                            buffers,
                            &counted,
                        );
                        laps.lap("sn_state");
                        last_state = s.counts();
                        // With regions the caps are the level's: this game's chunks and mobs, and the others' as the global
                        // tick last summed them (game/runtime/global_tick.rs).
                        if let Some((chunks, counts)) = self.level_wide_caps() {
                            s = s.with_others(chunks, counts);
                        }
                        categories = self.natural_categories(&s);
                        laps.lap("sn_categories");

                        spawn_selection::attempt_counters(false);
                        // The chunks' attempts in lanes, committed in the pass's order, where the parallel tick
                        // is on and nothing keeps the draws on this thread (`parallel::lanes_for`).
                        #[cfg(feature = "upstream-parallel-mobs")]
                        {
                            lanes = parallel::lanes_for(
                                scratch.candidates.len(),
                                !categories.is_empty(),
                            );
                            if lanes.is_some() && thundering {
                                parallel_pending_thunder = true;
                            }
                        }
                        state.insert(s)
                    }
                };
                #[cfg(feature = "upstream-parallel-mobs")]
                if let Some(lane_count) = lanes
                    && !parallel_pending_thunder
                {
                    let proposed = parallel::propose(
                        &level,
                        state,
                        &categories,
                        &scratch.candidates,
                        lane_count,
                    );
                    laps.lap("sn_propose");
                    parallel::commit(&level, state, proposed, &mut pending);
                }
                if lanes.is_none() {
                    let levels = thundering.then(|| self.tickets.levels());
                    // `ServerChunkCache.tickSpawningChunk`: for each shuffled chunk,
                    // roll thunder first (only random-ticking chunks), then run that
                    // chunk's spawn attempts, sharing the level's random stream. On a
                    // 1-in-100,000 thunder hit, exit the borrow of `Game` to execute
                    // the strike and resume at the same chunk's spawn attempts (#11375).
                    thunder_hit = advance_spawning_chunks(
                        &scratch.candidates,
                        &mut cursor,
                        &mut rolled_current,
                        &mut random,
                        |cx, cz| levels.as_ref().is_some_and(|l| l.random_ticking(cx, cz)),
                        |chunk, rng| {
                            if !categories.is_empty() && level.can_spawn_in_chunk(chunk.0, chunk.1)
                            {
                                let mut spawn =
                                    |l: &GameLevel, r: &SpawnRequest, rng: &mut LevelRandom| {
                                        let spawned = l.finalize_spawned(r, &mut pending, rng);
                                        if let Some(s) = &spawned {
                                            l.pending.borrow_mut().push(s.bounds);
                                        }
                                        spawned
                                    };
                                horizon_threads::work::set_chunk(chunk.0, chunk.1);
                                spawn_selection::spawn_for_chunk(
                                    &level,
                                    rng,
                                    state,
                                    &categories,
                                    chunk,
                                    &mut spawn,
                                    &mut |_| {},
                                );
                            }
                        },
                        |rest| {
                            if !categories.is_empty() {
                                prefetch_spawning_chunks(&level.w.world.chunks, rest);
                            }
                        },
                    );
                }
                let created = std::mem::take(&mut *level.spawned.borrow_mut());
                let rides = std::mem::take(&mut *level.rides.borrow_mut());
                (created, rides)
            };
            #[cfg(feature = "upstream-parallel-mobs")]
            if parallel_pending_thunder {
                parallel_pending_thunder = false;
                self.world.random = random;
                let levels = self.tickets.levels();
                let chunks: Vec<(i32, i32)> = scratch
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&(x, z)| levels.random_ticking(x, z))
                    .collect();
                self.thunder_pass(&chunks);
                laps.lap("sn_thunder");
                random = std::mem::replace(
                    &mut self.world.random,
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
                );
                continue;
            }
            if let Some((cx, cz)) = thunder_hit.take() {
                self.world.random = random;
                if !pending.is_empty() || !created.is_empty() || !rides.is_empty() {
                    self.add_spawned(std::mem::take(&mut pending), created, rides, false);
                }
                self.thunder_strike_chunk(cx, cz);
                random = std::mem::replace(
                    &mut self.world.random,
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
                );
                rolled_current = true;
                continue;
            }
            break (created, rides);
        };
        if let Some(state) = state {
            (scratch.spawn_players, scratch.spawn_buffers) = state.into_parts();
        }
        horizon_threads::work::clear_work();
        spawn_selection::attempt_counters(true);
        laps.lap("sn_attempts");
        self.world.random = random;
        // ServerChunkCache.lastSpawnState, for the debug overlay.
        self.spawn_counts.insert(self.dim, last_state);
        self.regions.last_caps = Some(last_state);
        self.add_spawned(pending, created, rides, false);
        if lanes.is_none() {
            self.tick_fresh_bolts(spawned_bolts_from);
        }
        scratch.candidates.clear();
        self.spawn_scratch = scratch;
        laps.lap("sn_finalize");
    }
    /// `NoiseBasedChunkGenerator.spawnOriginalMobs`: creature packs for a
    /// freshly generated chunk, from the biome at its corner column's top,
    /// with the chunk's decoration-seeded random, finalized with the
    /// region's random as generation adds them. The settings' own
    /// `disable_mob_generation` skips the pass, which is how the End's preset
    /// keeps its chunks empty (the dimension is also checked, as before, so a
    /// preset that fails to load cannot start filling the End).
    pub(super) fn spawn_generation_creatures(&mut self, cx: i32, cz: i32) {
        if !self.world.chunks.contains_key(&(cx, cz)) || self.dim == Dim::End {
            return;
        }
        let Some(terrain) = self.end.locator() else {
            return;
        };
        // `FlatLevelSource.spawnOriginalMobs` is empty: a superflat world places no packs. A mod's
        // chunk generator has them only for the chunks that ask (`vanilla_mobs_at`) or it declines.
        if !terrain.spawns_original_mobs_at(ChunkPos::new(cx, cz)) {
            return;
        }
        // `NoiseGeneratorSettings.disableMobGeneration`: the shipped End preset
        // asks for no packs at generation, and so would any dimension using it.
        if terrain.disable_mob_generation() {
            return;
        }
        let mut region = terrain.region_random(cx, cz);
        let any = region.as_any();
        let added = if let Some(r) = any.downcast_mut::<LegacyRandom>() {
            self.generation_creatures(cx, cz, &terrain, r)
        } else if let Some(r) = any.downcast_mut::<XoroshiroRandom>() {
            self.generation_creatures(cx, cz, &terrain, r)
        } else {
            return;
        };
        for nbt in added {
            self.load_mob(Tag::Compound(nbt), None);
        }
    }
    fn generation_creatures<Q: RandomSource + 'static>(
        &self,
        cx: i32,
        cz: i32,
        terrain: &VanillaTerrain,
        region: &mut Q,
    ) -> Vec<Compound> {
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_decoration_seed(self.level.seed, cx * 16, cz * 16);
        let mut added = Vec::new();
        let mut group = None;
        let level = self.natural_level();
        let source = [cx * 16, level.max_y(), cz * 16];
        let mut spawn = |l: &GameLevel, r: &SpawnRequest, region: &mut Q| {
            // Each pack starts without group data.
            if r.group_index == 0 {
                group = None;
            }
            let [x, y, z] = r.position;
            let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            let biome = l.zoomed_biome(bx, by, bz).map_or("", |b| b.name.as_str());
            let at = Vec3::new(x, y, z);
            match terrain.spawn_generated(r.entity, at, r.yaw, biome, region, &mut group) {
                Some(nbt) => {
                    added.push(nbt);
                    true
                }
                None => false,
            }
        };
        spawn_selection::spawn_mobs_for_chunk_generation(
            &level,
            source,
            (cx, cz),
            &mut random,
            region,
            &mut spawn,
            &mut |_| {},
        );
        added
    }
}
