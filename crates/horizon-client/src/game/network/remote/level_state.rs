//! Registries from the server, changing dimension and the chunk columns kept.

use super::*;

fn synced_enchantment_tags(
    registries: &Dynamic,
) -> Option<std::collections::HashMap<String, Vec<Arc<str>>>> {
    let entries = registries.registries.get("minecraft:enchantment")?;
    let tags = registries.tags.get("minecraft:enchantment")?;
    Some(
        tags.iter()
            .map(|(tag, ids)| {
                let members = ids
                    .iter()
                    .filter_map(|&id| usize::try_from(id).ok())
                    .filter_map(|id| entries.get(id))
                    .map(|(name, _)| Arc::from(name.as_str()))
                    .collect();
                (tag.clone(), members)
            })
            .collect(),
    )
}

impl Game<'_> {
    /// Build the remote enchantment table from the same registry snapshot's
    /// definitions and enchantment tags.
    pub(in crate::game) fn synced_enchantments(
        &self,
        registries: &Dynamic,
    ) -> Result<Option<Arc<horizon_client::enchant::Enchantments>>> {
        let entries: Vec<(&str, serde_json::Value)> = registries
            .registries
            .get("minecraft:enchantment")
            .into_iter()
            .flatten()
            .filter_map(|(name, data)| {
                Some((
                    name.as_str(),
                    horizon_client::scoreboard::tag_to_json(data.as_ref()?),
                ))
            })
            .collect();
        let tags = synced_enchantment_tags(registries);
        Ok(self
            .stations()
            .enchantments
            .with_entries_and_tags(entries.iter().map(|(n, v)| (*n, v)), tags)?
            .map(Arc::new))
    }

    pub(super) fn set_registries_body(&mut self, mut registries: Arc<Dynamic>) -> Result<()> {
        let older = self
            .remote
            .as_ref()
            .is_some_and(|r| !r.session.server_version().is_pinned_layout());
        // By registry, how many entries gave way to the game's own, and the first one's error.
        let mut own = std::collections::BTreeMap::<&str, (usize, String)>::new();
        // A refused entry leaves nothing applied.
        while let Err(error) = self.apply_registries(registries.clone()) {
            let root = self.res.core.item_data.root();
            let Some((kind, replaced)) = older
                .then(|| horizon_client::net::with_own_entry(&registries, &*error, root))
                .flatten()
            else {
                return Err(error);
            };
            own.entry(kind).or_insert_with(|| (0, error.to_string())).0 += 1;
            registries = Arc::new(replaced);
        }
        for (kind, (count, first)) in own {
            log::warn!(
                "Can't read {count} entries of the server's {kind} registry, using the game's own: {first}"
            );
        }
        Ok(())
    }
    fn apply_registries(&mut self, registries: Arc<Dynamic>) -> Result<()> {
        registries.check_dimensions()?;
        let enchantments = self
            .synced_enchantments(&registries)
            .map_err(|why| format!("enchantment registry: {why}"))?;
        let banners = self.stations().banners.synced(&registries).map(Arc::new);
        let items = self.server_items(&registries);
        let files = Arc::new(horizon_client::lan::data::world::Definitions::received(
            &registries,
        )?);
        let has = |key: &str| registries.registries.contains_key(key);
        let tests = has("minecraft:test_instance")
            .then(|| crate::game::test_instances::Tests::bind(&files, &self.ui.rules))
            .transpose()?;
        let transformers = has("minecraft:block_transformer")
            .then(|| {
                horizon_client::block_transform::Transformers::from_entries(
                    &self.pack.assets.registry,
                    files.entries("block_transformer"),
                    files.entries("worldgen/block_state_provider"),
                )
            })
            .transpose()?;
        let sulfur = has("minecraft:sulfur_cube_archetype")
            .then(|| {
                horizon_client::mobs::sulfur_cube::Archetypes::bind(
                    &files,
                    items.as_deref().unwrap_or_else(|| self.items()),
                    &self.res.motion().attributes,
                    &|name| horizon_client::mobs::NamedDamage::received(&registries, name),
                )
            })
            .transpose()?
            .map(Arc::new);

        // No table becomes visible until every registry above has bound.
        // The server's biomes the game lacks (a world data pack's) join the
        // game's table, from the data it sent: colours, meshing and the
        // chunk format all go through that table. The window's own server
        // thread set the world's table already.
        if self.integrated.is_none() {
            let table = registries
                .registries
                .get(BIOME_REGISTRY)
                .and_then(|list| client_biomes(self.res.biomes(), list))
                .map(Arc::new);
            if table.is_some() || self.world_biomes.is_some() {
                self.world_biomes_base = table.clone();
                self.world_biomes = table;
                let context = self.worker_context();
                self.streaming.reload_resources(&mut self.world, context);
            }
        }
        // The server's painting variants (a pack's included, data and all)
        // are stored on the remote session so this window resolves remote
        // paintings by the same names and sizes the server placed them with,
        // while keeping `self.painting_variants` untouched as the prepared fallback.
        let painting_variants = crate::game::paintings::PaintingVariants::from_synced(
            &registries,
            &self.painting_variants,
        );
        let biomes: Vec<u16> = registries
            .registries
            .get(BIOME_REGISTRY)
            .map(|list| {
                list.iter()
                    .map(|(name, _)| world_biomes!(self).id(name))
                    .collect()
            })
            .unwrap_or_default();
        self.set_server_items(items);
        if registries
            .registries
            .contains_key("minecraft:decorated_pot_pattern")
        {
            self.res.block_entity_render().bind_pot_patterns(
                self.res.item_defaults().entries(),
                files.entries("decorated_pot_pattern"),
            );
        }
        // The chat's `/locate biome` completions read the command registries,
        // which otherwise hold only this game's own biomes: the server's
        // (sent in configuration, datapack entries included) replace them.
        if let Some(list) = registries.registries.get(BIOME_REGISTRY) {
            self.ui.registries.biomes = list.iter().map(|(name, _)| name.clone()).collect();
            // Keep any biome tags already known (command exports, a local
            // reload): the snapshot carries ids, not tags.
            let tags = self
                .ui
                .registries
                .by_registry
                .get(BIOME_REGISTRY)
                .map_or_else(Vec::new, |r| r.tags.clone());
            self.ui.registries.by_registry.insert(
                BIOME_REGISTRY.to_owned(),
                horizon_client::command::RegistryIds {
                    ids: self.ui.registries.biomes.clone(),
                    tags,
                },
            );
        } else {
            // A replacement snapshot without the biome registry retires the
            // previous snapshot's biomes: both command views must follow, or
            // `/locate biome` keeps validating against a retired snapshot.
            self.ui.registries.biomes.clear();
            self.ui.registries.by_registry.remove(BIOME_REGISTRY);
        }
        if let Some(r) = self.remote.as_mut() {
            if let Some(table) = &sulfur {
                table.publish_client();
            }
            r.sulfur = sulfur;
            r.transformers = transformers;
            r.definitions = Some(files);
            r.tests = tests;
            r.enchantments = enchantments;
            r.banners = banners;
            r.painting_variants = painting_variants;
            let bits = ceil_log2(biomes.len());
            let column = r.chunk_format.layout();
            let noise_biomes = !r.session.server_version().is_pinned_layout();
            r.chunk_format = Arc::new(
                ChunkFormat::new(&r.dimension, biomes, bits)
                    .with_noise_biomes(noise_biomes)
                    .in_column(column),
            );
            r.registries = registries;
            r.resolve_clocks();
        }
        self.refresh_prediction_epoch();
        self.sync_enchantment_registries();
        self.invalidate_tagged_shader_ids();
        Ok(())
    }
    /// Switch to a (possibly new) dimension: a fresh client level.
    pub(super) fn enter_remote_dimension_body(
        &mut self,
        spawn: &play::SpawnInfo,
        keep_world: bool,
        reason: horizon_client::level_loading::Reason,
    ) {
        let external_session = self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.external_server);
        horizon_world::level::set_external_client_session(external_session);
        self.world.end_all_ghosts();
        // Every level has the sea level its server says (`CommonPlayerSpawnInfo.seaLevel`): the
        // table may still hold a local world's (a superflat Overworld's).
        if let Ok(key) = horizon_core::LevelKey::parse(&spawn.dimension) {
            horizon_world::level::register_sea_level(key, spawn.sea_level);
        }
        self.track_remote_levels(&spawn.dimension);
        // The replacement player starts with its inventory menu, even if the
        // server switched levels without closing the previous container.
        self.remote_close_local();
        self.set_screen(Screen::Playing);
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        // handleRespawn keeps the ClientLevel only for the same level key:
        // two levels sharing a dimension type are still two levels.
        let same = keep_world && r.heard_level.as_deref() == Some(spawn.dimension.as_str());
        let transition_screen = horizon_client_render::dimension_transition::select(
            mod_api::__private::dimension_key(&spawn.dimension),
            r.heard_level
                .as_deref()
                .map(mod_api::__private::dimension_key),
        );
        if !same {
            self.forget_all_remote_columns();
        }
        let r = self.remote.as_mut().unwrap();
        // A Horizon server's bulk edit sends whole columns with the light
        // from before its relight; any other server's packet light is final.
        let relight_resent = r.quiet_commands;
        let dimension_name = r
            .registries
            .name("minecraft:dimension_type", spawn.dimension_type)
            .unwrap_or("minecraft:overworld");
        let base = self.res.environment_of(dimension_name);
        let format = r.level_format(spawn, base);
        let (dimension, shape) = (format.dimension, format.shape);
        r.chunk_format = format.chunk_format;
        r.level_facts = format.facts;
        let packed = self.pack.environment_of(&spawn.dimension);
        let timelines = format.timelines;
        r.level_environment = format
            .environment
            .zip(format.type_data)
            .map(|(base, data)| {
                level_format::LevelEnvironment::with_timelines(
                    base,
                    data,
                    timelines,
                    &spawn.dimension,
                    packed,
                )
            });
        // A same-level respawn may replace the type without changing the clock or rain.
        self.sky_darken_memo.set(None);
        r.dimension = dimension;
        r.resolve_clocks();
        self.world.day_time = r.clock_time(r.default_clock);
        r.level = spawn.dimension.clone();
        r.level_key = mod_api::__private::dimension_key(&spawn.dimension);
        // 26.4's spawn info has no seed (its chunks hold their biomes zoomed); an older server's
        // adapter keeps the one it sent.
        let biome_seed = r.session.biome_seed();
        r.hashed_seed = biome_seed.unwrap_or(0);
        r.game_mode = spawn.game_type;
        r.flat = spawn.flat;
        r.loaded_sent = false;
        // A replacement LevelLoadingScreen starts its bar from nothing (the
        // first one carries on from the server's start).
        if self.player.is_some() {
            self.loading_progress = 0.0;
        }
        // startWaitingForNewLevel: `LevelLoadTracker.startClientLoad` and the
        // `LevelLoadingScreen`.
        r.level_load.start_client_load(client_millis(), reason);
        r.level_load.set_transition_screen(transition_screen);
        // A replacement LocalPlayer has fresh drop, ambient mood and sendPosition state.
        r.creative_drops = 0;
        self.ambience.moodiness = 0.0;
        r.position_sender = Default::default();
        r.sent_movement.set(r.sent_movement.get().replaced());
        r.local_position_base = None;
        r.predictions.clear();
        r.cake_prediction = None;
        self.set_mode_id(spawn.game_type);
        // handleLogin / handleRespawn: `MultiPlayerGameMode.setLocalMode(gameType,
        // previousGameType.orElse(null))` takes the server's previous mode as it is,
        // not the one the client happened to leave.
        self.previous_mode = spawn
            .previous_game_type
            .map(crate::game::game_mode::mode_from_id);
        self.dim = Dim::from_id(&spawn.dimension);
        self.audio.set_world(&spawn.dimension);
        // ClientPacketListener.handleLogin / handleRespawn: the server's
        // Player.getLastDeathLocation, for the recovery compass.
        self.level.last_death = spawn
            .last_death
            .as_ref()
            .map(|d| (d.dimension.clone(), d.pos));
        if !same {
            // A new ClientLevel: Minecraft.setLevel stops every sound.
            self.stop_sounds_for_new_level();
            let mut streaming = Streaming::new(
                Arc::new(NoTerrain),
                self.worker_context(),
                self.res.threads(),
            );
            streaming.remote = true;
            streaming.radius = self.streaming.radius;
            self.streaming = streaming;
            let (time, day) = (self.world.game_time, self.world.day_time);
            self.reset_client_world(biome_seed.unwrap_or(0));
            // Entity IDs belong to this ClientLevel, not the connection. A
            // same-level respawn keeps it; a replacement invalidates handles.
            self.native_lifecycle_open_started();
            self.native_lifecycle_world_ready();
            self.world.shape = shape;
            self.world.game_time = time;
            self.world.day_time = day;
            self.mobs.clear();
            self.clear_remote_objects();
            self.clear_remote_projectiles();
            self.dropped.clear();
            self.clear_client_particles();
            if let Some(r) = self.remote.as_mut() {
                r.entities.clear();
                r.entity_uuids.clear();
                r.glowing.clear();
                r.general_entities.clear();
                r.entity_mirror.clear();
                r.passenger_vehicles.clear();
                r.lerps.clear();
                r.cart_lerps.clear();
                r.stepped.clear();
                r.vehicle_step = None;
                r.head_lerps.clear();
                r.pending_items.clear();
                r.discarded.clear();
                // The entity ids are the old world's; the new dimension's
                // player entities re-map to their profiles on AddEntity.
                r.level_players.clear();
                r.level_player_names.clear();
                r.level_player_textures.clear();
                // A new ClientLevel: a new chunk storage, centred on 0, 0.
                r.chunk_center = (0, 0);
            }
            self.clear_lod_for_world_entry();
            self.pending_uploads.clear();
            if let Some(renderer) = self.renderer.as_mut() {
                renderer.clear_sections(self.world.layout());
            }
            // The new ClientLevel is told before setLevel drops the old one.
            let old = self
                .remote
                .as_mut()
                .and_then(|r| r.heard_level.replace(spawn.dimension.clone()));
            self.native_client_level_load(&spawn.dimension);
            if let Some(old) = old {
                self.native_client_level_unload(&old);
            }
        }
        self.sync_client_chunk_window();
        self.streaming.relight_resent = relight_resent;
        if biome_seed.is_none() {
            self.clear_lod_for_world_entry();
        }
        let has_sky = self
            .remote
            .as_ref()
            .is_none_or(|r| r.dimension.has_skylight);
        self.streaming.sky_light = has_sky;
        self.streaming.nether_shading = self.nether_lighting();
        // An older server's seed is already the hashed one its client's BiomeManager holds; a
        // 26.4 server's chunks hold a biome per block, which no zoom reads.
        self.streaming.biome_zoom = horizon_core::biome::BiomeZoom::new(biome_seed.unwrap_or(0));
        let player = self.player.as_ref();
        self.particles
            .detach_tracking_target(TrackingTarget::LocalPlayer, || {
                player.map(player_tracking_body)
            });
        self.drop_remote_player();
        // handleLogin / handleRespawn: LocalPlayer.setPortalCooldown, so a
        // player who arrives standing in a portal gets no overlay from it.
        self.portals.player.cooldown = spawn.portal_cooldown;
        if let Some(profile) = self.remote.as_ref().map(|remote| remote.profile) {
            self.initialize_entity(Holder::Player(profile), "minecraft:player");
        }
        self.finish_remote_level();
    }

    pub(super) fn sync_client_chunk_window(&mut self) {
        self.world.client_chunk_window = self
            .remote
            .as_ref()
            .filter(|_| !self.replay.playing())
            .map(|r| {
                (
                    r.chunk_center,
                    storage_range(r.view_distance).unsigned_abs(),
                )
            });
    }

    /// `ClientChunkCache.Storage.inRange`: within the storage around the
    /// view centre, `calculateStorageRange` (the server's radius, at least
    /// two, plus three) chunks each way.
    pub(super) fn remote_chunk_in_range_body(&self, x: i32, z: i32) -> bool {
        if self.replay.playing() {
            return true;
        }
        self.remote
            .as_ref()
            .is_none_or(|r| in_storage_range(r.view_distance, r.chunk_center, x, z))
    }
    pub(super) fn chunk_inside_remote_range_body(
        center: (i32, i32),
        distance: i32,
        x: i32,
        z: i32,
    ) -> bool {
        in_storage_range(distance, center, x, z)
    }
    /// The columns a moved or resized storage no longer holds. Returns the
    /// positions it freed (`forget_remote_columns`).
    pub(super) fn drop_remote_chunks_out_of_range_body(
        &mut self,
        center: (i32, i32),
        distance: i32,
    ) -> Vec<(i32, i32)> {
        let mut gone: horizon_client::fast_hash::FxHashSet<(i32, i32)> = self
            .world
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| !Self::chunk_inside_remote_range(center, distance, x, z))
            .collect();
        self.forget_remote_columns(&mut gone, true)
    }
    pub(super) fn set_remote_chunk_cache_radius_body(&mut self, distance: i32) {
        self.streaming.radius = self.streaming_render_distance(Some(distance));
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let old_range = storage_range(r.view_distance);
        let new_range = storage_range(distance);
        let center = r.chunk_center;
        r.view_distance = distance;
        self.sync_client_chunk_window();
        if old_range != new_range {
            // ClientChunkCache.updateViewRadius: a new storage of that size.
            self.drop_remote_chunks_out_of_range(center, distance);
            let columns: Vec<(i32, i32)> = self.world.chunks.keys().copied().collect();
            if let Some(r) = self.remote.as_mut() {
                r.chunk_slots.rebuild(distance, &columns);
            }
        }
    }
    /// Every column goes with the client level. Returns the positions it
    /// freed (`forget_remote_columns`).
    pub(super) fn forget_all_remote_columns_body(&mut self) -> Vec<(i32, i32)> {
        // The level is closing, so its entities go before the chunks under them.
        self.tell_client_level_entities_leave();
        let mut gone = self.world.chunks.keys().copied().collect();
        let freed = self.forget_remote_columns(&mut gone, false);
        if let Some(r) = self.remote.as_mut() {
            r.chunk_slots.clear();
        }
        freed
    }
    /// `ClientChunkCache.drop` only looks up positions in the current storage window.
    /// The exact position identifies the occupant: loading another column into the
    /// same slot already evicted the old one. A centre change alone did not.
    pub(super) fn forget_packet_columns(
        &mut self,
        gone: &mut horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    ) {
        let retained: horizon_client::fast_hash::FxHashSet<_> = gone
            .extract_if(|&(x, z)| !self.remote_chunk_in_range(x, z))
            .collect();
        if !retained.is_empty() {
            // ClientPacketListener.queueLightRemoval runs even when drop kept the
            // column. Its blocks still support the player on return. A full resend
            // inserts the light and queues fresh meshes for the unlit column.
            self.streaming
                .light_backlog_first(&mut self.world, retained.iter().copied());
            // The normal upload prune sees no removal from the chunk map.
            let mut spent = Vec::new();
            self.pending_uploads.remove_columns(&retained, &mut spent);
            self.streaming.free(spent);
            for &pos in &retained {
                self.world.end_column_ghosts(pos);
            }
            // Far terrain keeps the last live snapshot, including the
            // server's light. A later slot eviction must not replace it.
            self.observe_forgotten_columns(&retained);
            self.clear_remote_column_rendering(&retained);
            // The light engine's layers live in the sections themselves. Even
            // without a mesh, entities and particles sample them via World::light.
            let unlit = if self.streaming.sky_light { 0xf0 } else { 0 };
            for &pos in &retained {
                self.world.chunks.mutate_chunk(pos, |chunk| {
                    use horizon_client::chunk::Light;
                    let chunk = Arc::make_mut(chunk);
                    chunk.lit = false;
                    chunk.light_loaded = false;
                    for section in &mut chunk.sections {
                        if !matches!(section.light, Light::Uniform(v) if v == unlit) {
                            Arc::make_mut(section).light = Light::Uniform(unlit);
                        }
                    }
                });
            }
        }
        self.forget_remote_columns(gone, true);
    }

    fn observe_forgotten_columns(
        &mut self,
        gone: &horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    ) {
        let Some(lod) = &mut self.lod else { return };
        for &(x, z) in gone {
            self.lod_observe.remove(&(x, z));
            if self.streaming.is_lit(x, z)
                && let Some(chunk) = self.world.chunks.get(&(x, z))
            {
                lod.observe(chunk, self.res.facts());
            }
        }
    }

    fn clear_remote_column_rendering(
        &mut self,
        gone: &horizon_client::fast_hash::FxHashSet<(i32, i32)>,
    ) {
        self.streaming.forget_columns(&mut self.world, gone);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.remove_columns(gone.iter().copied());
        }
    }

    /// Forgets the `gone` columns (and empties the set): their chunks (freed on a thread
    /// of their own when there are many), their sections in the renderer and their block
    /// entities, each store once for all of them. When the level stays open,
    /// far terrain keeps their last state (`server_terrain`). Returns the
    /// positions it freed, in `gone`'s order: only those still resident,
    /// so a later forget of the same positions frees nothing.
    pub(super) fn forget_remote_columns_body(
        &mut self,
        gone: &mut horizon_client::fast_hash::FxHashSet<(i32, i32)>,
        keep_terrain: bool,
    ) -> Vec<(i32, i32)> {
        if gone.is_empty() {
            return Vec::new();
        }
        // The client chunk seam: one unload per column still resident, with
        // its data still there, before `take_remote_columns` frees it.
        let freed_at: Vec<(i32, i32)> = gone
            .iter()
            .filter(|&&(x, z)| self.world.chunks.contains_key(&(x, z)))
            .copied()
            .collect();
        for &(x, z) in &freed_at {
            self.client_chunk_unload(x, z, keep_terrain);
        }
        // A window's columns leave only when the server says so (`SetChunkCacheRadius`,
        // `ForgetLevelChunk`): a render distance shrink's release waits for these unloads and a
        // quiet spell after them (`update_world`, #19332).
        self.record_column_unload(!freed_at.is_empty());
        self.streaming
            .light_backlog_first(&mut self.world, gone.iter().copied());
        if keep_terrain {
            self.observe_forgotten_columns(gone);
        }
        let freed =
            horizon_client::streaming::Streaming::take_remote_columns(&mut self.world, gone);
        self.clear_remote_column_rendering(gone);
        horizon_client::chunk::free_columns(freed, gone.len());
        let gone_chunks: Vec<(i32, i32)> = gone.iter().copied().collect();
        self.world.block_entities.unload_chunks(&gone_chunks);
        if let Some(r) = self.remote.as_mut() {
            let view_distance = r.view_distance;
            for &pos in &freed_at {
                r.chunk_slots.remove(view_distance, pos);
            }
            r.attachments.retain(|holder, _| match *holder {
                Holder::Chunk([x, z]) => !gone.contains(&(x, z)),
                Holder::BlockEntity([x, _, z]) => !gone.contains(&(x >> 4, z >> 4)),
                _ => true,
            });
        }
        gone.clear();
        freed_at
    }
    /// `handleAnimate`: a player wakes up, or an entity gets the critical
    /// hit (`CRIT`) or magic critical hit (`ENCHANTED_HIT`) emitter.
    pub(super) fn remote_animate_body(&mut self, id: i32, action: u8) {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        let Some((target, body)) = self.remote_tracking_body(id) else {
            return;
        };
        let particle = match action {
            // Player.stopSleepInBed.
            0 => {
                if target == TrackingTarget::LocalPlayer {
                    self.sleeping = None;
                    self.sleep_timer = 100;
                }
                return;
            }
            1 => ParticleType::Crit,
            2 => ParticleType::EnchantedHit,
            _ => return,
        };
        self.particles
            .tracking_emitter(ParticleOptions::simple(particle), target, body);
    }
    /// `handleServerData`: the server list entry of the server joined keeps
    /// the icon the server sends (`ServerList.saveSingleServer`). Single
    /// player has no entry.
    pub(super) fn remote_server_data_body(&mut self, icon: Option<&[u8]>) {
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        if self.integrated.is_some() {
            return;
        }
        if let Ok(dir) = std::env::current_dir() {
            horizon_client::multiplayer::save_server_icon(
                &dir.join("saves"),
                &r.session.address,
                self.server_packs.server_name.as_deref(),
                icon,
            );
        }
    }
}

#[cfg(test)]
mod synced_enchantment_tests {
    use super::synced_enchantment_tags;
    use horizon_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};
    use horizon_protocol::registry::Dynamic;
    use std::sync::Arc;

    #[test]
    fn synced_enchantment_tags_resolve_ids_from_same_snapshot() {
        let mut registries = Dynamic::default();
        assert!(synced_enchantment_tags(&registries).is_none());
        registries.registries.insert(
            "minecraft:enchantment".into(),
            vec![
                ("minecraft:sharpness".into(), None),
                ("minecraft:smite".into(), None),
            ],
        );
        assert!(synced_enchantment_tags(&registries).is_none());
        registries.add_tags(&UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:enchantment".into(),
                tags: vec![TagEntry {
                    name: "horizon:enchantment/minecraft/sharpness/exclusive_set".into(),
                    ids: vec![1, -1, 9],
                }],
            }],
        });
        let tags = synced_enchantment_tags(&registries).unwrap();
        assert_eq!(
            tags["horizon:enchantment/minecraft/sharpness/exclusive_set"],
            vec![Arc::<str>::from("minecraft:smite")]
        );
    }
}
