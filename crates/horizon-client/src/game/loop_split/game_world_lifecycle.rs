//! World open/close transitions, entity teardown, and level persistence sync.

use super::*;

/// `computeNextAutosaveInterval`'s arithmetic: `Math.max(100, (int)(rate * 300.0F))`.
pub(super) fn autosave_interval(rate: f32) -> i64 {
    i64::from((rate * 300.0) as i32).max(100)
}

pub(super) fn reset_world_progress(adv: &mut advancements::AdvState, stats: &mut stats::Stats) {
    *adv = Default::default();
    *stats = Default::default();
}

impl Game<'_> {
    #[cfg(test)]
    pub(super) fn finish_open_world(
        &mut self,
        prepared: world_loading::PreparedWorld,
    ) -> Result<()> {
        self.finish_open_world_with_sync(prepared, None)
    }

    pub(super) fn finish_open_world_with_sync(
        &mut self,
        prepared: world_loading::PreparedWorld,
        sync: Option<lan::sync::SyncPreload>,
    ) -> Result<()> {
        self.reset_tutorial();
        // Another world: its generator, not the last one's Density line.
        self.debug_density.borrow_mut().clear();
        let world_loading::PreparedWorld {
            save_root,
            shapes,
            level,
            world,
            biomes,
            streaming,
            save,
            session_lock,
            rand_sequences,
            locator,
            loot,
            registry_files,
            owner_migration,
        } = prepared;
        self.server_loot = loot;
        let dim = Dim::from_id(&level.dimension);
        self.level_shapes = shapes;
        self.world_root = save_root.clone();
        // The root moves before the prepared level is installed. Until then a
        // final save must not run: the lock below only marks tag tables.
        self.world_adopted = false;
        self.owner_migration = owner_migration;
        // Saves and chunk readers share the same placeholder IDs.
        self.world_biomes = Some(biomes);
        self.world_biomes_base = self.world_biomes.clone();
        horizon_client::crash::set_detail(
            "World",
            format!("{} ({})", level.name, save_root.display()),
        );
        self.end.set_locator(locator);
        self.share_spawn_conditions();
        self.score = Default::default();
        let stack = startup::time("open.datapacks", || match registry_files {
            Some(files) => self.open_world_datapacks_with(&level.enabled_features, Some(files)),
            None => self.open_world_datapacks(&level.enabled_features),
        })?;
        if let Some(tables) = &self.world_tables {
            for id in [
                "minecraft:overworld",
                "minecraft:the_nether",
                "minecraft:the_end",
            ]
            .into_iter()
            .chain(self.level_shapes.extra().iter().map(|level| level.id))
            {
                if let Ok(key) = horizon_core::LevelKey::parse(id) {
                    tables.bound.publish_level(key);
                }
            }
        }
        let root = self.options.resources.clone();
        self.invalidate_tagged_shader_ids();
        self.damage_tag_generation = self.damage_tag_generation.wrapping_add(1);
        // A code-mod switch can have rebuilt the root since `Game::new`.
        self.structure_spawns = horizon_client::mobs::spawn_selection::StructureSpawns::load(&root);
        // Native tag reads use the lock to tell that the tag tables are ready; refresh loop tags.
        self.session_lock = Some(session_lock);
        self.bind_parts()?;
        self.refresh_recipe_property_context();
        let sync_step = startup::step("open.sync_data");
        // Keep the no-pack preload; a world's packs replace it atomically (reloads keep sync).
        lan::sync::open_world_sync_data(
            &self.options.resources,
            &self.res.core.item_data,
            &pack_files(&self.world_tables),
            &self.health_resources.damage,
            self.world_biomes.clone().filter(|b| b.has_packs()),
            self.world_tables
                .as_ref()
                .map(|tables| tables.bound.files.clone()),
        )
        .map_err(|e| world_loading::OpenFailure::DataPacks(format!("world registries: {e}")))?;
        drop(sync_step);
        // Warm this world's pack-aware loot data before gameplay can unpack
        // a container's pending table on its first inventory access.
        startup::time("open.loot", || self.load_server_loot());
        let data_step = startup::step("open.saved_data");
        // MinecraftServer's constructor reads CustomBossEvents before any
        // server event.
        self.bosses = Default::default();
        self.load_bossbars();
        // ServerLevel's constructor reads its Raids saved data before any
        // server event; their randoms are seeded on the first raid tick.
        if self.remote.is_none() {
            self.read_raids();
        }
        // Adopt the no-pack preload before mod hooks below call `registry_sync()`;
        // otherwise `sync_data` misses the cache and builds network recipes twice (#25257).
        // No earlier: it waits for the preload, which has the work above to finish beside.
        if let Some(sync) = sync {
            horizon_client::spans::startup::time("server.sync_adopt", || {
                sync.adopt(&pack_files(&self.world_tables))
            });
        }
        self.announce_data_bound(mod_api::TagsUpdateCause::ServerDataLoad { reload: false });
        self.announce_loot_tables_all_loaded(false);
        self.resolve_enchantment_answers();
        self.resolve_enchant_particles();
        self.announce_data_maps_updated(mod_api::DataMapsUpdateCause::ServerReload);
        self.sync_recipe_content();
        reset_world_progress(&mut self.adv, &mut self.stats);
        self.prefetch_advancement_tree(&stack);
        drop(data_step);
        let install_step = startup::step("open.install");
        self.restore_player_state = true;
        self.rand_sequences = rand_sequences;
        // ServerLevel.getWorldBorder: the level in place reads its own saved
        // border when it is made, before any command (the parked levels read
        // theirs in `open_level`).
        self.border = self.load_border(dim);
        self.set_mode_id(level.mode());
        self.previous_mode = level.previous_game_mode.map(game_mode::mode_from_id);
        let mut level = level;
        level.drop_undecodable_items(&self.items().component_registry);
        let mut inventory = self.load_saved_inventory(&level);
        if self.creative && level.inventory.is_empty() && level.position.is_none() {
            for (i, name) in [
                "minecraft:grass_block",
                "minecraft:stone",
                "minecraft:oak_planks",
                "minecraft:glass",
                "minecraft:torch",
                "minecraft:oak_log",
                "minecraft:chest",
                "minecraft:furnace",
                "minecraft:diamond_pickaxe",
            ]
            .iter()
            .enumerate()
            {
                inventory[i] = Some(ItemStack::new(name, 1));
            }
        }
        let (yaw, pitch) = self
            .options
            .look
            .unwrap_or((level.rotation[0], level.rotation[1]));
        self.yaw = yaw;
        self.pitch = pitch;
        self.selected = level.selected_slot.clamp(0, 8) as usize;
        self.streaming = streaming;
        self.share_emergency(&self.streaming);
        self.world = world;
        self.inventory = inventory;
        self.save = self.with_profession_save_snapshot(save);
        // Without the command export there are no tables yet: a world of its own makes them here,
        // so that its chunks have the registry from the first read.
        let tables =
            if self.options.execution_role.is_client() {
                self.save.tables.get()
            } else {
                Some(self.save.tables.get_or_init(|| {
                    Arc::new(horizon_client::save::SaveTables::new(&self.pack.assets))
                }))
            };
        if let Some(tables) = tables {
            tables.install_component_item_tags(&self.ui.registries.item_tags);
            tables.install_saved_item_registry(self.items().component_registry.clone());
        }
        // MinecraftServer.prepareLevels: the saved tickets come back.
        self.tickets = if self.options.execution_role.is_client() {
            Default::default()
        } else {
            horizon_client::ticket_levels::ChunkTickets::with_saved_portal(
                self.save.load_portal_tickets(),
            )
            .with_travel_only_tickets(self.exploits.disable_vanilla_chunk_loaders)
        };
        // The ride the player's file names, once the vehicle is in the world.
        self.pending_vehicle = level.root_vehicle;
        self.level = level;
        self.cmds.waypoint_icons.clear();
        if let Some(icon) = Self::waypoint_icon_from_saved(self.level.player_extra.as_ref()) {
            self.cmds
                .waypoint_icons
                .insert(commands::Target::Player, icon);
        }
        // `WorldLoader`: the selection `configurePackRepository` made is the world data's.
        self.record_pack_selection();
        self.check_mod_mismatch();
        self.world_adopted = true;
        // ServerRecipeBook.loadUntrusted: recipes the manager does not have are dropped.
        let index = &world_stations!(self).recipe_index;
        let book = &mut self.level.recipe_book;
        book.recipes.retain(|r| index.contains(r));
        book.to_be_displayed.retain(|r| index.contains(r));
        self.enter_opened_dim(dim);
        self.audio.set_world(dim.id());
        // LevelStorageAccess.getIconFile: this save's icon.png is what the
        // Select World list shows.
        self.world_icon = Some(WorldIcon {
            path: save_root.join("icon.png"),
            last_attempt: None,
        });
        let wg = self.level.world_gen(&save_root);
        self.world_flat = wg.is_some_and(|w| w.preset == horizon_client::save::WorldPreset::Flat);
        self.world_debug = wg.is_some_and(|w| w.preset == horizon_client::save::WorldPreset::Debug);
        self.block_ticks = self.levels.new_ticks(self.level.seed as i32);
        // The level's alias reaches its ticks at once, before a level-load handler schedules any.
        self.block_ticks
            .set_alias(self.world.chunks.alias().clone());
        self.tick_chunks.clear();
        self.clear_entities();
        self.player = None;
        // LivingEntity.readAdditionalSaveData: the sleeper comes back in
        // its bed; `tick_sleep` wakes it if the bed is gone.
        self.sleeping = self.level.sleeping_pos;
        self.sleep_timer = 0;
        self.player_beds.clear();
        // The restored bed joins the beds `free_left_beds` frees on waking,
        // as `lie_in_bed` registered it when the sleeper first lay down;
        // without this the saved bed stays occupied (and a straw bed
        // unbroken) after the restored sleeper gets up.
        if let Some(head) = self.sleeping {
            self.occupy_bed(head);
        }
        self.spawn = None;
        self.respawn_config = self
            .level
            .respawn_elsewhere
            .as_ref()
            .map(respawn_anchor::RespawnConfig::from_saved);
        self.spawn_origin = None;
        self.spawn_hook_fired = false;
        self.spawn_hook_cancelled = false;
        self.spawn_spiral = Default::default();
        self.spawn_beside_failure = None;
        self.player_spawn = None;
        self.creatures.reset_trader();
        self.creatures.cat = Default::default();
        self.creatures.custom_spawners.clear();
        self.portals = Default::default();
        self.experience = Experience {
            level: self.level.xp_level,
            progress: self.level.xp_progress,
            total: self.level.xp_total,
            score: self.level.score,
        };
        self.restore_effects();
        self.mining = None;
        self.container = None;
        let kinds = std::mem::take(&mut self.be_anims.kinds);
        self.be_anims = horizon_client::block_entity_anim::BlockEntityAnims {
            kinds,
            ..Default::default()
        };
        self.carried = None;
        self.using = None;
        self.set_screen(Screen::Playing);
        self.hide_title();
        self.clear_lod_for_world_entry();
        self.pending_uploads.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.clear_sections(self.world.layout());
        }
        self.apply_settings();
        let facts = self.dimension_type_of(dim);
        self.streaming.sky_light = facts.height.has_skylight;
        self.streaming.nether_shading =
            facts.cardinal_light == horizon_world::dimension_type::CardinalLight::Nether;
        drop(install_step);
        startup::time("open.world_state", || self.load_world_state())?;
        self.native_world_opened(dim);
        startup::time("open.portal_levels", || self.open_saved_portal_levels())
    }
    /// The world's memory went back to the allocator with it, but mimalloc hands a heap's free
    /// pages back only when that heap's own thread collects (`heap.c:191`: `mi_collect` collects
    /// the calling thread's heap and no other's), and nothing asks a worker that is between jobs.
    /// A quit to the title therefore kept the closed world's pages: measured on this machine,
    /// +576 MB of committed memory over a fresh title, of which the heap census could name only
    /// 2.4 MB - the pages were free and nobody's thread had looked at them.
    ///
    /// Asked at the close: every worker gives back what its own heap holds free within
    /// `horizon_threads::RELEASE_POLL`, and this thread's forced collect frees the free spans of
    /// the arenas and the segments the exited server thread left behind. Measured effect on the
    /// same run: +449 MB instead of +576 (three runs each, spread under 5 MB).
    ///
    /// Asking again later, once the title is up, measured *worse* (+583 MB with a repeat every
    /// three seconds, +593 with one repeat after ten): the forced collect on this thread pulls
    /// the abandoned segments into its own heap, where they stop being reclaimable. One ask, at
    /// the close, is both the cheaper and the better point.
    ///
    /// The world also holds things a fresh title does not: the shared worldgen bundle, the loot
    /// tables (the next world's preload reads both again), the light scratch pool, and the End
    /// state's locator, which is the last live reference to the bundle after the streaming and the
    /// server thread let go. They are dropped here, before the heaps collect (#19332).
    pub(crate) fn give_back_memory_after_world_close(&mut self) {
        crate::game::world_update::set_release_pending(
            &mut self.release_when_settled,
            &mut self.release_last_unload,
            false,
        );
        self.release_after_join = None;
        self.applied_far_distance = 0;
        // Dropped before forgetting the cache, or the bundle outlives the world.
        self.end.set_locator(None);
        if !self.options.split_guest {
            growth::forget_live_features(&self.res);
            horizon_client::vanillagen::forget_shared_data();
            horizon_client::structure_blocks::forget_loot_data();
            world_loading::world_data_released();
            horizon_client::light::release_scratch();
            if self.integrated.is_none() && self.remote.is_none() && self.world.chunks.is_empty() {
                horizon_client::chunk::clear_shared_uniform();
            }
        }
        horizon_threads::release_everywhere();
    }
    pub(super) fn finish_close_world(&mut self) -> Result<()> {
        self.drawn_swing = Default::default();
        self.ambience.clear(&mut self.audio);
        // updateLevelInEngines(null): every sound stops; the music manager
        // lets go of its track.
        self.stop_audio_for_close();
        if self.remote.is_some() {
            self.world_icon = None;
            return self.leave_server(None);
        }
        self.close_udp_sockets();
        // The save screen has finished every write before releasing storage.
        self.ui.dispatcher = Default::default();
        self.server_loot.set(None);
        self.set_server_items(None);
        if let Err(error) = self.world_writes.flush() {
            log::warn!("Horizon: an autosave's level.dat did not reach the disk: {error}");
        }
        self.world_writes.clear_error();
        // Every write is finished: a failed guest file or a deferred "saved" of this world must
        // not carry into the next one.
        self.player_autosaves = Default::default();
        self.pending_autosave_notification = false;
        self.session_lock = None;
        self.clear_world_parts();
        self.world_adopted = false;
        self.world_icon = None;
        horizon_client::crash::clear_detail("World");
        self.debug_charts.reset();
        self.boss_overlay.reset();
        // GameRenderer.resetData (Minecraft.clearClientLevel).
        self.item_activation.reset();
        self.kept_block_entities.get_mut().clear();
        self.mod_view_distances.take();
        self.mod_block_draws.take();
        self.bosses = Default::default();
        // The window's streaming keeps the world's generator (and the shared
        // worldgen bundle) alive; the empty generator lets them go (#19332).
        self.forget_streaming_terrain();
        self.world = Game::world_for_mods(self.res.facts().air, 0);
        self.level_shapes = Default::default();
        self.player = None;
        self.score.clear_sidebar_cache();
        // A standalone replay leaves this way, past `hud_disconnected`.
        self.end_chat_peek();
        self.native_camera_frame = None;
        // `LocalPlayer`'s constructor: `KeyMapping.resetToggleKeys`, so a sneak or sprint toggled
        // in this world is not still on in the next one.
        self.reset_toggle_keys();
        self.sleeping = None;
        self.sleep_timer = 0;
        self.player_beds.clear();
        self.clear_entities();
        self.set_screen(Screen::Playing);
        self.release_lod();
        self.lod_first_load = false;
        self.pending_uploads.clear();
        if let Some(r) = self.renderer.as_mut() {
            r.release_world_memory(self.world.layout());
        }
        horizon_client::lan::conn::forget_shared_frames();
        horizon_client::structure_blocks::forget_loot_data();
        horizon_client::vanillagen::forget_shared_data();
        // Clear sync data (registries, dialog tags) so dialogs don't leak
        // between worlds.
        lan::sync::forget_sync_data();
        lan::sync::forget_server_sources();
        let mut title = self
            .new_title(std::env::current_dir()?.join("saves"))
            .with_user(|| self.options.player_name());
        title.last_server = self.settings.file.string("lastServer");
        title.skip_multiplayer_warning = self.settings.file.bool("skipMultiplayerWarning");
        self.show_title(title);
        self.capture(false);
        self.give_back_memory_after_world_close();
        Ok(())
    }
    /// Let go of every entity of the level (saved first): the next world
    /// opened must not inherit them, nor save them as its own.
    pub(crate) fn clear_entities(&mut self) {
        self.clear_pending_mob_actions();
        self.stand_draws.get_mut().clear();
        self.mobs.clear();
        self.last_hurt_by_player.clear();
        self.dropped.clear();
        self.orbs.clear();
        self.orb_grid.invalidate();
        self.creatures.projectiles.clear();
        self.falling.clear();
        self.transient_blocks.clear();
        self.tnts.clear();
        self.boats.clear();
        self.carts.clear();
        self.armor_stands.clear();
        self.cushions.clear();
        self.item_frames.clear();
        self.paintings.clear();
        self.others.clear();
        self.dragon.discard();
        self.crystals.clear();
        self.breath_clouds.clear();
        self.tridents.clear();
        self.rockets.clear();
        self.bolts.clear();
        self.clear_client_particles();
        self.riding = None;
        self.persist = Default::default();
        self.missing_professions.clear();
        self.entity_attachments.clear();
        self.clear_remote_objects();
        self.clear_remote_projectiles();
        self.levels.clear();
        self.entity_vertices.clear();
        self.see_through_vertices.clear();
        self.glowing_vertices.get_mut().clear();
        self.shadow_only_vertices.get_mut().clear();
        self.clear_entity_marks();
        self.skin_models
            .borrow_mut()
            .restart(&mut self.skin_frame.borrow_mut());
        self.skin_frame.borrow_mut().clear_draws();
    }

    /// Copy the live player and world state into the `Level` that gets saved.
    pub(crate) fn sync_level(&mut self) {
        self.level.player_impulse = self.player.as_ref().map(|p| p.impulse);
        self.level.player_fall_particles = self
            .player
            .as_ref()
            .map(|p| p.spawn_extra_particles_on_fall);
        // Level.write saves the game rules (game_rules.dat) with the rest.
        self.level.game_rules = self.ui.rules.by_name();
        // PrimaryLevelData.setDifficulty: /difficulty and the options button change it.
        self.level.difficulty =
            horizon_client::title::DIFFICULTIES[usize::from(self.ui.difficulty) & 3].into();
        self.level.time = self.world.game_time;
        self.level.weather = self.world.weather;
        // level.dat holds the Overworld clock's total, whichever level is in place.
        self.level.day_time = self.command_clock_time("minecraft:overworld");
        self.level.end_clock = Some(self.world.end_clock);
        // A server has no player of its own; `enter_guest` puts one in
        // `self.player` only while a command reads it.
        if self.player.is_none() && self.options.dedicated.is_some() {
            return;
        }
        self.level.selected_slot = self.selected as i32;
        let mode = self.mode_id();
        // The vehicle the player rides (`ServerPlayer.saveParentVehicle`).
        let others = self
            .lan
            .as_ref()
            .map(|h| self.ridden_by_others(&h.hub.guests, self.dim.id(), None, false))
            .unwrap_or_default();
        let vehicle = self.parent_vehicle_tag(self.riding, &others);
        // `LivingEntity.deathTime` and `Player.sleepCounter` of the player whose turn it is.
        let death_time = match self.lan_acting {
            Some(conn) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .map_or(0, |g| g.death_time as i32),
            None => self.death_time().unwrap_or(0),
        };
        let sleep_timer = self.sleep_timer;
        // Only the local player's file is this one's to rewrite.
        let local = self.serving.is_none() && self.options.dedicated.is_none();
        let level = &mut self.level;
        level.creative = self.creative;
        level.game_mode = mode;
        level.previous_game_mode = self.previous_mode.map(mod_api::GameMode::id);
        // `Player.abilities` of the server player whose turn it is, not what a file held.
        if let Some(abilities) = self.acting_abilities {
            level.abilities = Some(abilities);
            level.fly_speed = Some(abilities.flying_speed);
        }
        level.spawn = self.spawn.map(|s| [s.x, s.y, s.z]);
        level.sleeping_pos = self.sleeping;
        level.respawn_elsewhere = self.respawn_config.map(|c| c.saved());
        level.rotation = [self.yaw, self.pitch];
        level.xp_level = self.experience.level;
        level.xp_progress = self.experience.progress;
        level.xp_total = self.experience.total;
        level.score = self.experience.score;
        level.root_vehicle = vehicle.as_ref().map(|v| v.2).or(self.pending_vehicle);
        // The ride's tree, or none once the file's own came back.
        match vehicle {
            Some((tag, ..)) => {
                let extra = level
                    .player_extra
                    .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
                if let horizon_core::nbt::Tag::Compound(map) = extra {
                    map.insert("RootVehicle".into(), tag);
                }
            }
            None if local && self.pending_vehicle.is_none() => {
                if let Some(horizon_core::nbt::Tag::Compound(map)) = &mut level.player_extra {
                    map.remove(&"RootVehicle".into());
                }
            }
            None => {}
        }
        if let Some(p) = &self.player {
            level.position = Some([p.position.x, p.position.y, p.position.z]);
            level.health = p.health.health();
            level.absorption = p.health.absorption();
            let extra = level
                .player_extra
                .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
            if let horizon_core::nbt::Tag::Compound(map) = extra {
                map.insert(
                    "Fire".into(),
                    horizon_core::nbt::Tag::Short(
                        p.fire_ticks.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                    ),
                );
                map.insert("Air".into(), horizon_core::nbt::Tag::Short(p.air as i16));
                // LivingEntity.addAdditionalSaveData and Player.addAdditionalSaveData.
                for (key, ticks) in [
                    ("HurtTime", p.health.hurt.hurt_time),
                    ("DeathTime", death_time),
                    ("SleepTimer", sleep_timer as i32),
                ] {
                    map.insert(key.into(), horizon_core::nbt::Tag::Short(ticks as i16));
                }
                // Entity.saveWithoutId writes TicksFrozen only above 0.
                if p.ticks_frozen > 0 {
                    map.insert(
                        "TicksFrozen".into(),
                        horizon_core::nbt::Tag::Int(p.ticks_frozen),
                    );
                } else {
                    map.remove(&"TicksFrozen".into());
                }
                // Entity.saveWithoutId: the live portal cooldown, as for Fire/Air.
                map.insert(
                    "PortalCooldown".into(),
                    horizon_core::nbt::Tag::Int(self.portals.player.cooldown),
                );
                // Entity.saveWithoutId: the `Invulnerable` flag always, its
                // `invulnerable_time` window only while open, like a mob's
                // save (arismoko/horizon#916).
                map.insert(
                    "Invulnerable".into(),
                    horizon_core::nbt::Tag::Byte(i8::from(p.health.permanently_invulnerable)),
                );
                if p.health.invulnerable_time > 0 {
                    map.insert(
                        "invulnerable_time".into(),
                        horizon_core::nbt::Tag::Int(p.health.invulnerable_time),
                    );
                } else {
                    map.remove(&"invulnerable_time".into());
                }
                // Entity.saveWithoutId writes NoGravity only while set, so the
                // /data and nbt= selectors see the live flag (as the player file).
                if p.no_gravity {
                    map.insert("NoGravity".into(), horizon_core::nbt::Tag::Byte(1));
                } else {
                    map.remove(&"NoGravity".into());
                }
                // LivingEntity.addAdditionalSaveData: AttributeMap.pack.
                map.insert("attributes".into(), p.saved_attributes());
            }
            level.fall_distance = p.fall_distance;
            // Entity.saveWithoutId: `putBoolean("OnGround", onGround())`, the live flag (a
            // server sets it from every move packet), not the value the world was loaded with.
            level.on_ground = p.ground.on_ground;
            // LivingEntity.addAdditionalSaveData: `putBoolean("FallFlying",
            // isFallFlying())` reads the live glide flag, so `/data get`
            // and `nbt=` selectors see a gliding player as 1b.
            level.fall_flying = p.fall_flying;
            level.food = p.health.food.food;
            level.saturation = p.health.food.saturation;
            level.food_exhaustion = p.health.food.exhaustion;
            level.food_tick_timer = p.health.food.timer;
            level.flying = p.flying;
        }
        level.inventory = self
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                s.as_ref()
                    .map(|s| (i as u8, s.item.to_string(), s.count, s.damage))
            })
            .collect();
        level.inventory_components = self
            .inventory
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i as u8, s.as_ref()?.extra.clone()?)))
            .collect();
        if let Some(s) = &self.offhand {
            level
                .inventory
                .push((150, s.item.to_string(), s.count, s.damage));
            if let Some(extra) = s.extra.clone() {
                level.inventory_components.insert(150, extra);
            }
        }
        for (equipment_slot, s) in self.equipment.iter().enumerate() {
            if let (Some(s), Some(slot)) = (s, horizon_client::save::saved_slot(equipment_slot)) {
                level
                    .inventory
                    .push((slot, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(slot, extra);
                }
            }
        }
        // Vanilla stores armor in slots 100 (feet) to 103 (head).
        for (i, s) in self.armor.iter().enumerate() {
            if let Some(s) = s {
                level
                    .inventory
                    .push((103 - i as u8, s.item.to_string(), s.count, s.damage));
                if let Some(extra) = s.extra.clone() {
                    level.inventory_components.insert(103 - i as u8, extra);
                }
            }
        }
        level.dimension = self.dim.id().to_owned();
        // An open ender chest holds the live copy. Only the same block entity
        // counts: a replacement's items must not overwrite the player's own
        // ender inventory (`close_ender_chest` guards the same way).
        if let Some((key, expected)) = self.ender_open
            && expected.is_none_or(|generation| {
                self.world.block_entities.generation(&key) == Some(generation)
            })
            && let Some(BlockEntity::Chest(items)) = self.world.block_entities.get(&key)
        {
            self.ender_items = items.clone();
        }
        level.ender_items = self.ender_items.clone();
        level.active_effects = self.potions.effects.saved();
    }
    /// The saved player's hands, armor, body, saddle and ender chest go in
    /// their fields; the 36 inventory slots come back.
    ///
    /// `ItemStack.CODEC` builds each against this world's item prototypes: a
    /// saved value equal to the prototype's is left out of the stack's patch.
    pub(super) fn load_saved_inventory(&mut self, level: &Level) -> Vec<Option<ItemStack>> {
        let prototypes = self.items().component_defaults.clone();
        let canonical = |mut stack: ItemStack| {
            horizon_client::item_data::clean_stack(&mut stack, &prototypes);
            stack
        };
        let mut inventory = vec![None; 36];
        self.armor = [None, None, None, None];
        self.offhand = None;
        self.equipment = Default::default();
        self.ender_items = if level.ender_items.len() == 27 {
            level
                .ender_items
                .iter()
                .cloned()
                .map(|s| s.map(canonical))
                .collect()
        } else {
            vec![None; 27]
        };
        for (slot, id, count, damage) in &level.inventory {
            let stack = canonical(ItemStack {
                stack_id: horizon_core::provenance::StackId::NONE,
                item: Arc::from(id.as_str()),
                count: *count,
                damage: *damage,
                extra: level.inventory_components.get(slot).cloned(),
            });
            if (100..104).contains(slot) {
                self.armor[usize::from(103 - slot)] = Some(stack);
            } else if *slot == 150 {
                self.offhand = Some(stack);
            } else if let Some(equipment_slot) = horizon_client::save::equipment_slot(*slot) {
                self.equipment.set(equipment_slot, Some(stack));
            } else if let Some(cell) = inventory.get_mut(usize::from(*slot)) {
                *cell = Some(stack);
            }
        }
        inventory
    }
    /// `MinecraftServer.isAutoSave`: /save-off applies to all of the server's levels.
    pub(super) fn automatic_saves_enabled(&self) -> bool {
        self.server_lists
            .as_ref()
            .is_none_or(|lists| lists.lock().unwrap().autosave)
    }
    /// `ChunkMap.saveChunksEagerly`: snapshot only while the tick and writer
    /// have room. NBT encoding, compression and durable writes stay on workers.
    pub(super) fn save_chunks_eagerly(&mut self) {
        // No world open (`world_root` is set by `finish_open_world`): the save
        // is `Game::new`'s placeholder under the working directory.
        if self.world.carrier_fences.is_broken()
            || self.remote.is_some()
            || self.world_root.as_os_str().is_empty()
            || self.agent.hold_server
            || self.clock.sprinting()
            || !self.automatic_saves_enabled()
        {
            return;
        }
        self.save_items_that_crossed();
        let deadline = self
            .server_tick_deadline
            .unwrap_or_else(|| Instant::now() + self.clock.tick_duration());
        if self.world.modified.is_empty() {
            return;
        }
        // The records queued below carry this batch's live villager claim snapshot directly,
        // without mutating a shared global slot across concurrent regions.
        let poi_claims = self.poi_claim_snapshot();
        let abandoned = self.regions.abandoned.clone();
        let mut modified = std::mem::take(&mut self.world.modified);
        let save = Arc::clone(&self.save);
        let loaded: horizon_client::fast_hash::FxHashSet<_> = modified
            .iter()
            .copied()
            .filter(|key| self.world.chunks.contains_key(key))
            .collect();
        let provenance_sink = self
            .provenance_on()
            .then(|| {
                self.lan
                    .as_ref()
                    .and_then(|host| host.hub.provenance().map(|sink| (sink, host.hub.ticks)))
            })
            .flatten();
        modified.save_eagerly(
            Instant::now(),
            || Instant::now() < deadline && save.active_chunk_writes() < 128,
            |key| loaded.contains(&key),
            |key| {
                // `saveChunkIfNeeded` saves only a LevelChunk, so a lit one; a
                // column still waiting for its light keeps its queue entry.
                if self.world.chunks.get(&key).is_none_or(|c| !c.lit) {
                    return false;
                }
                // Stamp and snapshot provenance before `with_entities` captures the chunk for disk,
                // and defer publishing `Pass::Save` until the writer thread durably persists the
                // chunk so a queued or failed write cannot seal the ledger ahead of disk.
                let on_persisted: Option<Box<dyn FnOnce() + Send>> =
                    provenance_sink.as_ref().and_then(|(sink, tick)| {
                        let census = self.collect_chunk_provenance([key])?;
                        if census.is_empty() {
                            return None;
                        }
                        let sink = Arc::clone(sink);
                        let tick = *tick;
                        Some(Box::new(move || {
                            for (place, held) in &census {
                                sink.census(&horizon_core::provenance::Census {
                                    tick,
                                    pass: horizon_core::provenance::Pass::Save,
                                    place: *place,
                                    held,
                                });
                            }
                        }) as Box<dyn FnOnce() + Send>)
                    });
                let Some(chunk) = self.world.chunks.get(&key) else {
                    return false;
                };
                let chunks = self.with_entities([chunk]);
                match save.save_later_with_poi_claims_on_persisted(
                    &chunks,
                    &self.pack.assets.registry,
                    world_biomes!(self),
                    abandoned.as_deref(),
                    Some(poi_claims.clone()),
                    on_persisted,
                ) {
                    Ok(_) => true,
                    Err(e) => {
                        log::warn!("Horizon: failed to save changed chunks: {e}");
                        false
                    }
                }
            },
        );
        self.world.modified = modified;
    }
}
