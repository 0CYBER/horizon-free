impl Levels {
    /// Sets the neighbour update chain limit of the levels made from now on.
    pub(super) fn set_max_chained_neighbor_updates(&mut self, max: i32) {
        self.max_chained_neighbor_updates = Some(max);
    }

    /// Set `horizon-structure-seed-salt` for levels opened by this server.
    pub(super) fn set_structure_seed_salt(&mut self, salt: i64) {
        self.structure_seed_salt = salt;
    }

    pub(super) fn structure_seed_salt(&self) -> i64 {
        self.structure_seed_salt
    }

    /// Set `max-world-size`, before the levels' borders are loaded.
    pub(super) fn set_absolute_max_size(&mut self, limit: i32) {
        self.absolute_max_size = Some(limit);
    }

    /// Set `horizon-feature-seed-salt`, before the levels' generators are created.
    pub(super) fn set_feature_seed_salt(&mut self, salt: i64) {
        self.feature_seed_salt = salt;
    }

    /// Active placed-feature decoration seed salt (`0` = vanilla).
    pub(super) fn feature_seed_salt(&self) -> i64 {
        self.feature_seed_salt
    }

    /// `MinecraftServer.createLevels`: each level's border, once its saved settings are read,
    /// gets `setAbsoluteMaxSize(getAbsoluteMaxWorldSize())`. Its size is kept; its bounds are
    /// clamped to the limit.
    pub(super) fn limit_border(
        &self,
        mut border: horizon_client::worldborder::WorldBorder,
    ) -> horizon_client::worldborder::WorldBorder {
        if let Some(limit) = self.absolute_max_size {
            border.set_absolute_max_size(limit);
        }
        border
    }

    /// The block ticks of a new level, with the server's neighbour update chain limit.
    pub(super) fn new_ticks(&self, random_tick_seed: i32) -> Ticks {
        let mut ticks = Ticks::new(random_tick_seed);
        if let Some(max) = self.max_chained_neighbor_updates {
            ticks.set_max_chained_neighbor_updates(max);
        }
        ticks
    }

    /// Queue `dim` to be saved at the start of the next server tick; a level already queued is
    /// not queued twice.
    pub(in crate::game) fn request_save(&mut self, dim: Dim) {
        if !self.requested_saves.contains(&dim) {
            self.requested_saves.push(dim);
        }
    }

    /// Whether a save of `dim` is still waiting for a tick that admits
    /// saves (the arismoko/horizon#2488 gate holds it back).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::game) fn save_pending(&self, dim: Dim) -> bool {
        self.requested_saves.contains(&dim)
    }

    /// Drop a save of `dim` still waiting for a tick: its level is gone.
    pub(super) fn cancel_requested_save(&mut self, dim: Dim) {
        self.requested_saves.retain(|saved| *saved != dim);
    }

    /// Every stand of every parked level forgets its rest key (see `Game::forget_stand_rests`).
    pub(in crate::game) fn forget_stand_rests(&mut self) {
        for level in self.parked.values_mut() {
            level.armor_stands.for_each_quiet(|s| s.rest = None);
        }
    }

    /// Clears far-LOD decoded chunk and region-header caches in every parked level.
    pub(super) fn clear_lod_caches(&self) {
        for level in self.parked.values() {
            level.save.clear_lod_caches();
        }
    }

    /// Evicts expired far-LOD decoded chunks in every parked level.
    pub(super) fn prune_expired_lod_decoded(&self) {
        for level in self.parked.values() {
            level.save.prune_expired_lod_decoded();
        }
    }

    /// Clear every parked level and dimensions recorded as heard open.
    pub(super) fn clear(&mut self) {
        self.parked.clear();
        self.heard_open.clear();
        self.requested_saves.clear();
        self.runtime.clear();
    }

    /// A parked level, without opening or loading it.
    pub(super) fn parked_world(&self, dim: Dim) -> Option<&World> {
        self.parked.get(&dim).map(|level| &level.world)
    }

    /// The world of the level not in place whose dimension is `dimension`
    /// (`minecraft:the_nether`), found without collecting the parked levels.
    pub(super) fn parked_world_of(&self, dimension: &str) -> Option<&World> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.world)
    }

    /// The mobs of the level not in place whose dimension is `dimension`.
    pub(in crate::game) fn parked_mobs_of(&self, dimension: &str) -> Option<&[Mob]> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.mobs[..])
    }

    /// The world of the level not in place whose dimension is `dimension`, to
    /// change. A change reaching a level whose close is queued cancels that close: otherwise it
    /// would be dropped with the level (`close_idle_levels`).
    pub(super) fn parked_world_mut_of(&mut self, dimension: &str) -> Option<&mut World> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                &mut level.world
            })
    }

    /// The save folder of the level not in place whose dimension is `dimension`.
    pub(super) fn parked_save_of(&self, dimension: &str) -> Option<&Arc<SaveDir>> {
        self.parked_of(dimension).map(|level| &level.save)
    }

    /// The streaming of the level not in place whose dimension is `dimension`.
    pub(super) fn parked_streaming_of(&self, dimension: &str) -> Option<&Streaming> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| &level.streaming)
    }

    /// A parked level's existing generator query worker, without switching levels.
    pub(super) fn parked_locator_of(&self, dimension: &str) -> Option<Arc<VanillaTerrain>> {
        self.parked_of(dimension)?.locator.clone()
    }

    /// The streaming of the level not in place whose dimension is `dimension`, to change: a
    /// ticket it holds cancels a queued close, as a world change does (`close_idle_levels`).
    pub(super) fn parked_streaming_of_mut(&mut self, dimension: &str) -> Option<&mut Streaming> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                &mut level.streaming
            })
    }

    /// `ServerLevel.setChunkForced`: force a column in an already open level without changing the acting
    /// player's level; the same queue and load barrier serve the active level.
    pub(super) fn force_parked_chunk(
        &mut self,
        dimension: &str,
        x: i32,
        z: i32,
        forced: bool,
    ) -> Option<bool> {
        let level = self.parked_mut_of(dimension)?;
        Some(
            level
                .streaming
                .set_forced_loaded(&mut level.world, x, z, forced),
        )
    }

    pub(super) fn parked_anims(&self, dim: Dim) -> Option<&BlockEntityAnims> {
        self.parked.get(&dim).map(|level| &level.anims)
    }

    /// The worlds of the levels not in place.
    /// A parked level's world border.
    pub(super) fn parked_border(
        &self,
        dim: Dim,
    ) -> Option<&horizon_client::worldborder::WorldBorder> {
        self.parked.get(&dim).map(|level| &level.border)
    }

    pub(super) fn install_profession_save_snapshots(
        &self,
        table: Arc<horizon_client::mobs::villager::ResolvedProfessions>,
    ) {
        for level in self.parked.values() {
            level.save.install_profession_snapshot(table.clone());
        }
    }

    pub(super) fn install_mob_map_snapshots(
        &self,
        snapshot: &Arc<horizon_client::neoforge_mob_maps::NeoForgeMobMaps>,
        registries: Option<&Arc<horizon_client::mobs::finalize::SpawnRegistries>>,
    ) {
        for level in self.parked.values() {
            if let Some(terrain) = &level.locator {
                terrain.set_mob_maps(snapshot);
                if let Some(registries) = registries {
                    terrain.set_spawn_registries(registries);
                }
            }
        }
    }

    pub(super) fn parked_worlds(&self) -> impl Iterator<Item = &World> {
        self.parked.values().map(|level| &level.world)
    }

    /// The streamers of the levels not in place.
    pub(super) fn parked_streamings(
        &self,
    ) -> impl Iterator<Item = &horizon_client::streaming::Streaming> {
        self.parked.values().map(|level| &level.streaming)
    }

    /// Abort every parked level's generation, as a crash stop does for the
    /// level in place (`Streaming::abort_generation_for_a_crash`).
    pub(super) fn abort_parked_generation_for_a_crash(&mut self) {
        for level in self.parked.values_mut() {
            level.streaming.abort_generation_for_a_crash();
        }
    }

    /// The level not in place, in `dim`; a change through it cancels a queued close
    /// (`close_idle_levels`).
    pub(super) fn parked_mut(&mut self, dim: Dim) -> Option<&mut Parked> {
        let level = self.parked.get_mut(&dim)?;
        level.not_closing();
        Some(level)
    }

    /// A parked level's world border, mutable. Cancels a queued close like
    /// `parked_mut` does.
    pub(super) fn parked_border_mut(
        &mut self,
        dim: Dim,
    ) -> Option<&mut horizon_client::worldborder::WorldBorder> {
        let level = self.parked.get_mut(&dim)?;
        level.not_closing();
        Some(&mut level.border)
    }

    /// A parked level by its exact dimension identity, without swapping it in.
    pub(super) fn parked_of(&self, dimension: &str) -> Option<&Parked> {
        self.parked
            .iter()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| level)
    }
    pub(super) fn parked_mut_of(&mut self, dimension: &str) -> Option<&mut Parked> {
        self.parked
            .iter_mut()
            .find(|(dim, _)| dim.id() == dimension)
            .map(|(_, level)| {
                level.not_closing();
                level
            })
    }

    /// Whether a parked level's general rows hold any of these UUIDs (arismoko/horizon#792's
    /// dimension-transfer check: a destination may not already hold a row
    /// of the travelling tree's UUIDs).
    pub(in crate::game) fn parked_general_holds_any_uuid(
        &self,
        dim: Dim,
        uuids: &std::collections::HashSet<[i32; 4]>,
    ) -> bool {
        self.parked.get(&dim).is_some_and(|parked| {
            parked
                .general
                .rows
                .iter()
                .any(|row| uuids.contains(&row.uuid))
        })
    }

    /// The entities of a parked level, counted as `Game::entity_count` counts the one in place.
    pub(super) fn parked_entity_count(&self, dim: Dim) -> Option<usize> {
        let l = self.parked.get(&dim)?;
        Some(
            l.mobs.iter().filter(|m| !m.removed).count()
                + l.dropped.len()
                + l.orbs.len()
                + l.projectiles.len()
                + l.carts.len()
                + l.boats.len()
                + l.falling.len()
                + l.paintings.len()
                + l.item_frames.len()
                + l.armor_stands.len()
                + l.cushions.len()
                + l.tridents.len()
                + l.rockets.len()
                + l.tnts.len()
                + l.crystals.len()
                + l.breath_clouds.len()
                + l.ominous_spawners.len()
                + l.others.len()
                + l.bolts.len()
                + l.fangs.list.len()
                + l.dragon.iter().count()
                + l.knots.len(),
        )
    }

    /// The mobs of a parked level.
    pub(super) fn parked_mobs(&self, dim: Dim) -> Option<&[Mob]> {
        self.parked.get(&dim).map(|level| &*level.mobs)
    }

    pub(super) fn parked_perf_views(
        &self,
    ) -> impl Iterator<Item = (Dim, &World, EntityCountView<'_>)> {
        self.parked.iter().map(|(&dim, level)| {
            (
                dim,
                &level.world,
                entity_count_view!(level, &level.projectiles, &level.general.rows, &level.knots),
            )
        })
    }

    /// A parked level's loose entities, for `horizon-report`: items, experience orbs,
    /// projectiles, minecarts and boats.
    pub(super) fn parked_entity_counts(&self, dim: Dim) -> Option<[usize; 5]> {
        self.parked.get(&dim).map(|l| {
            [
                l.dropped.len(),
                l.orbs.len(),
                l.projectiles.len(),
                l.carts.len(),
                l.boats.len(),
            ]
        })
    }

    /// The scheduled block and fluid tick counts of every parked level, for
    /// the server watchdog's level stats (`ServerLevel.getWatchdogStats`).
    pub(super) fn parked_tick_counts(&self) -> Vec<(Dim, usize, usize)> {
        self.parked
            .iter()
            .map(|(&dim, level)| {
                (
                    dim,
                    level.block_ticks.blocks.count(),
                    level.block_ticks.fluids.count(),
                )
            })
            .collect()
    }

    /// The forced chunks of every level not in place, released.
    #[allow(dead_code)]
    pub(super) fn release_parked_forced_chunks(&mut self) {
        for level in self.parked.values_mut() {
            level.streaming.clear_forced();
        }
    }

    /// The levels that are not in place, by dimension.
    pub(super) fn parked_dims(&self) -> Vec<Dim> {
        self.parked.keys().copied().collect()
    }
}
