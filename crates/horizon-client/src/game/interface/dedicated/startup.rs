use super::{
    ADMIN_FEEDBACK_PROPERTY, FAR_PROPERTY, FEATURE_SEED_SALT_PROPERTY, GAME_MODES, Game, Lists,
    OnlineMode, Result, SLOW_TICK_MS, STRUCTURE_SEED_SALT_PROPERTY, ServerProperties, ServerState,
    Setup, StartupControl, Trigger, USER_CACHE, UserCache, WorldRequest, backup_recovery,
    biome_regions, convert_old_users, force_upgrade_existing_world, legacy_mob_owner_uuid,
    load_anticheat, load_chat_filter, load_combat, load_entities, load_exploits, load_mod_http,
    load_provenance, log, log_from, parse_feature_seed_salt, profiles, removed_moderation_warning,
    report, running, supervised, viewed, virtual_op, warn_removed_filter,
};
use horizon_client::{datapack::InitialPackSelection, lan::SecureChat, spans::startup};
use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Instant,
};

struct HostFeatures {
    far: i32,
    anticheat_on: bool,
}

impl Game<'_> {
    /// A refusal during account conversion or bind stops startup without a server error.
    pub(super) fn start_dedicated(
        &mut self,
        setup: &mut Setup,
        startup_began: &mut bool,
    ) -> Result<Option<ServerState>> {
        let props = &setup.props;
        let level_name = &setup.level_name;
        // Who gets a vanilla root two mods take over, before the world's commands are built.
        self.native_commands.overrides = crate::game::native_server::command_overrides(&props.raw);
        // Main's WorldLoader: a new world's dimensions come from
        // server.properties before the server starts.
        let world_dir = std::env::current_dir()?
            .join(&setup.universe)
            .join(level_name);
        let level_data_step = startup::step("server.level_data");
        // Main.main's `validateAndCreateAccess`, before anything reads or writes the world: a
        // world holding a symbolic link is refused, so no write goes through one, and so is a
        // world another server has open.
        horizon_client::title::world_management::validate_world_folder(&world_dir)?;
        let lock = horizon_client::save::SessionLock::acquire(&world_dir)?;
        let initial_packs = self.dedicated_level_data(setup, &world_dir)?;
        let new_world = initial_packs.is_some();
        drop(level_data_step);
        if let Some(upgrade) = setup.force_upgrade.filter(|_| !new_world) {
            force_upgrade_existing_world(&world_dir, upgrade, &lock)?;
        }
        // Main.main: the warning, then the safe selection the world loads with (`safe_mode`).
        let safe_mode = setup
            .safe_mode
            .then(|| self.begin_safe_mode(&world_dir))
            .transpose()?;

        // The console thread starts first, as in initServer.
        let console = start_console()?;
        let secure_chat = open_services(&setup.universe, props);
        announce_version(props.game_mode);
        let port = setup.port.unwrap_or(props.server_port as u16);
        let init_step = startup::step("server.init");
        let online = server_identity(props, port)?;
        if !prepare_user_lists(props, &world_dir) {
            return Ok(None);
        }
        let lists = self.install_dedicated_lists(props)?;
        // Load `[entities]` before mod startup hooks and level opens so mods reading or
        // partially overriding spawn limits see `server.toml`'s configured defaults.
        load_entities();
        // Apply the ticket policy before the first level restores saved portal tickets.
        self.exploits = load_exploits();
        drop(init_step);

        log("INFO", &format!("Preparing level \"{level_name}\""));
        let before_world_step = startup::step("server.before_world");
        let folder = world_dir.to_string_lossy().into_owned();
        // The mods' common and server configs, read before the server starts.
        self.native_configs_server_start(&world_dir, true);
        if !new_world {
            biome_regions::choose(&world_dir, &lock)?;
        }
        let (feature_seed_salt, structure_seed_salt) = self.configure_dedicated_levels(props)?;
        // The registries the server sends are read on a helper thread while the world prepares, as
        // single player's server thread does (`integrated::serve`): they need only the item data.
        // The world's open adopts them, only without data packs of its own, before its mod hooks
        // can ask for them.
        let sync = super::super::lan::sync::preload_sync_data(&self.res.core.item_data);
        let startup_control = self.control.take().map(StartupControl::start).transpose()?;
        let mut request = WorldRequest::new(
            &folder,
            Some(level_name),
            Some(props.seed),
            props.game_mode == 1,
            None,
            Arc::new(crate::game::api_values::game_rule_registry()),
        )?
        .with_feature_seed_salt(feature_seed_salt)
        .with_structure_seed_salt(structure_seed_salt)
        // Keep the original guard until safe mode has saved or rolled back, even
        // if preparation drops the request or the prepared world on error.
        .with_session_lock(lock.clone());
        request.initial_packs = initial_packs;
        drop(before_world_step);
        let prepared = self.prepare_world_and_rules(request)?;
        let hooks_step = startup::step("server.hooks");
        *startup_began = true;
        self.native_server_about_to_start(true);
        self.gather_permission_nodes(&props.permission_handler);
        self.native_server_starting(true);
        self.native_lifecycle_open_started();
        // `finish_open_world` loads the data packs, which admits the reloadable registries (WorldLoader)
        // before the server listens or reports Ready.
        let provenance = startup::time("server.provenance", || load_provenance(&world_dir))?;
        prepared.save.set_provenance(provenance.is_some());
        drop(hooks_step);
        startup::time("server.open_world", || {
            self.finish_open_world_with_sync(prepared, sync)
        })?;
        // Main.main's `access.saveDataTag`: the packs loaded, so their selection is the world's.
        if let Some(safe_mode) = safe_mode {
            safe_mode.keep(self);
        }
        drop(lock);

        self.apply_dedicated_properties(props, new_world)?;
        startup::time("server.settle_spawn", || self.settle_spawn())?;
        if self.level.spawn.is_none() {
            // A stop signal ended the search. Teardown saves and the next start searches again.
            return Ok(None);
        }
        startup::time("server.prepare_levels", || self.prepare_levels())?;
        if !self.listen_dedicated(props, &lists, port, online, secure_chat)? {
            return Ok(None);
        }
        let features = self.configure_dedicated_host(props, &world_dir, &lists, provenance);
        self.dedicated_world_ready(setup.started, props, setup.kept_pages.take())?;
        let state = self.dedicated_state(props, lists, console, features);
        // Keep answering server-events until every startup stage (including the listen attempt)
        // is complete; the first tick can then take over the same endpoint.
        if let Some(startup) = startup_control {
            self.control = startup.finish(false);
        }
        Ok(Some(state))
    }

    /// Only a new world gets an initial pack selection.
    fn dedicated_level_data(
        &mut self,
        setup: &Setup,
        world_dir: &Path,
    ) -> Result<Option<InitialPackSelection>> {
        // A native world has no `level.dat_old` recovery to run: its guard and
        // stores are validated read-only first, and only a genuinely new world
        // gets fresh generator settings written. A new world's pack selection
        // rides into world creation (`initial_packs`).
        let mut initial_packs = None;
        let mut create = |game: &mut Self| -> Result<()> {
            initial_packs = Some(game.write_world_gen(
                world_dir,
                &setup.props,
                setup.bonus_chest,
                setup.safe_mode,
            )?);
            Ok(())
        };
        if horizon_client::save::is_native_world(world_dir) {
            if horizon_client::save::dedicated_world_needs_creation(world_dir)? {
                create(self)?;
            } else {
                self.check_missing_mods(world_dir, setup.allow_missing_mods)?;
            }
        } else {
            backup_recovery::prepare_dedicated_level_data(
                self,
                world_dir,
                &setup.level_name,
                create,
                |game| game.check_missing_mods(world_dir, setup.allow_missing_mods),
            )?;
        }
        Ok(initial_packs)
    }

    fn install_dedicated_lists(&mut self, props: &ServerProperties) -> Result<Arc<Mutex<Lists>>> {
        let mut lists = Lists::load()?;
        lists.use_whitelist = props.white_list;
        lists.enforce_whitelist = props.enforce_whitelist;
        lists.op_level = props.op_permission_level;
        lists.player_idle_timeout = props.player_idle_timeout;
        self.regions.global.idle_minutes.store(
            props.player_idle_timeout,
            std::sync::atomic::Ordering::Relaxed,
        );
        let lists = Arc::new(Mutex::new(lists));
        self.server_lists = Some(lists.clone());
        Ok(lists)
    }

    fn configure_dedicated_levels(&mut self, props: &ServerProperties) -> Result<(i64, i64)> {
        // Read before the levels are made: each one's block ticks take it (`Levels::new_ticks`).
        self.levels
            .set_max_chained_neighbor_updates(props.max_chained_neighbor_updates);
        // `max-world-size` limits every level's border (`MinecraftServer.createLevels`): set before
        // the world's levels read their borders.
        self.levels.set_absolute_max_size(props.max_world_size);
        let feature_seed_salt = parse_feature_seed_salt(props.raw.get(FEATURE_SEED_SALT_PROPERTY))
            .map_err(|why| {
                format!(
                    "{FEATURE_SEED_SALT_PROPERTY}: {why}; use a decimal or 0x-prefixed hexadecimal 64-bit integer, or remove the line"
                )
            })?;
        self.levels.set_feature_seed_salt(feature_seed_salt);
        if feature_seed_salt != 0 {
            log(
                "INFO",
                "Feature decoration seed salting enabled (horizon-feature-seed-salt)",
            );
        }
        let structure_seed_salt =
            parse_feature_seed_salt(props.raw.get(STRUCTURE_SEED_SALT_PROPERTY)).map_err(
                |why| {
                    format!(
                        "{STRUCTURE_SEED_SALT_PROPERTY}: {why}; use a decimal or 0x-prefixed hexadecimal 64-bit integer, or remove the line"
                    )
                },
            )?;
        self.levels.set_structure_seed_salt(structure_seed_salt);
        if structure_seed_salt != 0 {
            log(
                "INFO",
                "Structure placement seed salting enabled (horizon-structure-seed-salt)",
            );
        }
        Ok((feature_seed_salt, structure_seed_salt))
    }

    fn apply_dedicated_properties(
        &mut self,
        props: &ServerProperties,
        new_world: bool,
    ) -> Result<()> {
        // Two mods take over one vanilla root and no `command-override` line picks one.
        let conflicts = self.native_commands.conflicts();
        if !conflicts.is_empty() {
            return Err(conflicts.join("; ").into());
        }
        if new_world {
            self.level.hardcore = props.hardcore;
        }
        // The single-player host's state is not used: players have their own files.
        self.level.position = None;
        // DedicatedServer.initServer: worldData.setGameType; forceDifficulty.
        // `load_world` restored difficulty from level.dat; server.properties wins
        // (vanilla's forceDifficulty), including health_rules used for despawn (arismoko/horizon#4694).
        self.set_default_game_mode(props.game_mode);
        // MinecraftServer.setDifficulty: a hardcore world is always hard.
        self.ui.difficulty = if self.level.hardcore {
            3
        } else {
            props.difficulty as u8
        };
        self.level.set_difficulty(self.ui.difficulty);
        self.sync_rules();
        // DedicatedServer.initServer: a legacy `announce-player-achievements`
        // sets the show_advancement_messages rule once, as the file is read.
        if let Some(announce) = props.announce_player_achievements {
            let value = horizon_client::gamerules::Value::Bool(announce);
            if self.ui.rules.set("show_advancement_messages", value) {
                self.game_rule_changed("minecraft:show_advancement_messages", value, None);
            }
        }
        // ChunkMap.setServerViewDistance clamps the view distance to 2..32; the simulation
        // distance goes to PlayerList and the DistanceManager as written, so 0 or 1 tick less
        // than 2 (the tickets floor their level at 0).
        self.settings.render_distance = props.view_distance.clamp(2, 32);
        self.settings.simulation_distance = props.simulation_distance;
        // Nothing is kept around the spawn while nobody is on.
        self.streaming.radius = -1;
        Ok(())
    }

    fn configure_dedicated_host(
        &mut self,
        props: &ServerProperties,
        world_dir: &Path,
        lists: &Arc<Mutex<Lists>>,
        provenance: Option<Arc<dyn horizon_core::provenance::Sink>>,
    ) -> HostFeatures {
        let tail_step = startup::step("server.tail");
        self.sync_ops(lists);
        let anticheat = load_anticheat();
        let anticheat_on = anticheat.enabled;
        let chat_filter = load_chat_filter();
        // The server's rule, kept on the server side: the window's own PvP option stays the
        // player's and is never overwritten by server.toml.
        self.set_pvp_legacy_rules(load_combat());
        self.read_runtime_level_cap(|key| props.raw.get(key));
        self.set_mod_http(load_mod_http());
        // Horizon's far ring (docs/hosting.md): server.toml's `max_view_distance`.
        let far = props
            .raw
            .get(FAR_PROPERTY)
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(0)
            .max(0);
        let (registry, biomes) = (&self.pack.assets.registry, self.res.biomes().clone());
        if let Some(host) = self.lan.as_mut() {
            if far > host.hub.config.view_distance {
                host.hub.far = Some(horizon_client::lan::far::Far::new(far, registry, biomes));
                log(
                    "INFO",
                    &format!("Sending saved chunks up to {far} chunks away (max_view_distance)"),
                );
            }
            if supervised()
                && let Err(error) = host.hub.load_restart_players(world_dir)
            {
                log(
                    "WARN",
                    &format!("Could not restore restart protection: {error}"),
                );
            }
            host.hub.set_anticheat(anticheat);
            let folder = std::path::Path::new("");
            if let Err(error) = host.hub.keep_anticheat_case_numbers(folder) {
                log(
                    "WARN",
                    &format!("[Anticheat] a restart may use case numbers again: {error}"),
                );
            }
            host.hub.set_chat_filter(chat_filter);
            host.hub.set_provenance(provenance);
            warn_removed_filter();
            if let Some(warning) = removed_moderation_warning(
                std::path::Path::new("chat-filter-mutes.json"),
                &lists.lock().unwrap().bans,
                horizon_server_files::duration::now_millis(),
                running,
            ) {
                log("WARN", &warning);
            }
            // The viewed areas' chunk caps (arismoko/horizon#3716): server.toml's `max_viewed_*` settings.
            let (caps, clamped) = viewed::ViewedCaps::from_properties(|key| props.raw.get(key));
            if let Some(asked) = clamped {
                let max = viewed::MAX_LOADED_PER_PLAYER;
                log(
                    "WARN",
                    &format!(
                        "max_viewed_loaded_chunks is {asked}, but a client keeps at most {max} \
                         columns of a viewed level: using {max}"
                    ),
                );
            }
            host.hub.viewed.caps = caps;
            host.hub.spawn_protection = props.spawn_protection;
            host.hub.chat_spam_threshold = props.chat_spam_threshold_seconds.wrapping_mul(20);
            host.hub.command_spam_threshold = props.command_spam_threshold_seconds.wrapping_mul(20);
            // Off: an operator's commands reach no other player, only the log.
            host.hub.admin_feedback_to_ops = props
                .raw
                .get(ADMIN_FEEDBACK_PROPERTY)
                .is_none_or(|v| v.trim() != "false");
        }
        if self.provenance_on()
            || self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.anticheat_command_level().is_some())
        {
            self.refresh_provenance_commands();
        }
        drop(tail_step);
        HostFeatures { far, anticheat_on }
    }

    fn dedicated_world_ready(
        &mut self,
        started: Instant,
        props: &ServerProperties,
        kept_pages: Option<horizon_threads::KeptPages>,
    ) -> Result<()> {
        log(
            "INFO",
            &format!(
                "Done ({:.3}s)! For help, type \"help\"",
                started.elapsed().as_secs_f64()
            ),
        );
        // DedicatedServer.initServer ends with saveEverything(false, true, true).
        if self.save_game_if_storage_healthy(true)? {
            self.log_saved_levels();
        }
        startup::time("server.give_back_pages", || drop(kept_pages));
        if let Some(host) = self.lan.as_mut() {
            host.hub.entity_range_percent = props.entity_broadcast_range_percentage;
        }
        // The dedicated server's open is complete before its first tick.
        self.native_lifecycle_world_ready();
        Ok(())
    }

    fn dedicated_state(
        &mut self,
        props: &ServerProperties,
        lists: Arc<Mutex<Lists>>,
        console: mpsc::Receiver<String>,
        HostFeatures { far, anticheat_on }: HostFeatures,
    ) -> ServerState {
        let virtual_operator = virtual_op::load_settings();
        let mut state = ServerState {
            lists,
            console,
            empty_ticks: 0,
            empty_since: None,
            given_back: 0,
            released_at: Instant::now(),
            pause_when_empty_seconds: props.pause_when_empty_seconds,
            ticks: Default::default(),
            paused: false,
            broadcast_console: props.broadcast_console_to_ops,
            broadcast_rcon: props.broadcast_rcon_to_ops,
            op_level: props.op_permission_level,
            game_mode: props.game_mode,
            force_game_mode: props.force_game_mode,
            report: None,
            memory_due: None,
            perf: horizon_client::server_perf::ServerPerf::new(
                0.0,
                self.options.spikes.unwrap_or(SLOW_TICK_MS),
            ),
            perf_epoch: Instant::now(),
            horizon: horizon_client::server_perf::horizon_options(
                if self.lan.as_ref().is_some_and(|h| h.hub.far.is_some()) {
                    far as u32
                } else {
                    0
                },
                horizon_client::lod_net::distance_property(
                    props.raw.get(horizon_client::lod_net::PROPERTY),
                ),
                anticheat_on,
            ),
            compression: props.network_compression_threshold,
            view: (
                props.view_distance.clamp(2, 32) as u32,
                props.simulation_distance.max(0) as u32,
            ),
            max_players: props.max_players.max(0) as usize,
            virtual_operator,
        };
        horizon_client::server_perf::warm_hardware();
        if let Some(file) = std::env::var_os("HORIZON_TRACE").filter(|f| !f.is_empty()) {
            self.record_report(
                &mut state,
                &report::Plan {
                    seconds: report::MAX_SECONDS,
                    samples: false,
                    timeline: true,
                    file: Some(file.into()),
                    trigger: Trigger::Env,
                    sampler: Default::default(),
                },
            );
        }
        state
    }
}

fn start_console() -> std::io::Result<mpsc::Receiver<String>> {
    let (tx, console) = mpsc::channel();
    std::thread::Builder::new()
        .name("Server console handler".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            while let Some(line) = super::read_console_line(&mut stdin) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
    Ok(console)
}

fn open_services(universe: &Path, props: &ServerProperties) -> Arc<SecureChat> {
    // Main: Services.create loads the universe's usercache.json.
    let (mut cache, warnings) = UserCache::load(universe.join("usercache.json"));
    for warning in warnings {
        log_from("main", "WARN", &warning);
    }
    // DedicatedServer.initServer: names nobody has resolve offline only without authentication.
    cache.resolve_offline_users = !props.online_mode;
    *USER_CACHE.lock().unwrap() = Some(cache);
    // A legacy mob owner's name converts over this server's cache and
    // the profile service (`convertMobOwnerIfNecessary`), as at load.
    horizon_client::save::install_legacy_owner_resolver(legacy_mob_owner_uuid);
    // Services.create: the services' public keys, fetched in the
    // background (they check players' chat keys).
    Arc::new(SecureChat::new(
        props.enforce_secure_profile && props.online_mode,
        || {
            let discovery = profiles::discovery_url();
            profiles::fetch_profile_key_keys(&discovery).unwrap_or_else(|e| {
                ::log::error!("{e}");
                Vec::new()
            })
        },
    ))
}

fn announce_version(game_mode: i32) {
    log(
        "INFO",
        &format!(
            "Starting minecraft server version {}",
            horizon_core::VANILLA_VERSION
        ),
    );
    log("INFO", "Loading properties");
    log(
        "INFO",
        &format!(
            "Default game type: {}",
            GAME_MODES[game_mode as usize].to_uppercase()
        ),
    );
}

fn server_identity(props: &ServerProperties, port: u16) -> Result<Option<Arc<OnlineMode>>> {
    // MinecraftServer.initializeKeyPair (only online mode uses it).
    log("INFO", "Generating keypair");
    let online = if props.online_mode {
        Some(Arc::new(OnlineMode::generate(
            props.prevent_proxy_connections,
        )?))
    } else {
        None
    };
    log(
        "INFO",
        &format!(
            "Starting Minecraft server on {}:{port}",
            if props.server_ip.is_empty() {
                "*"
            } else {
                &props.server_ip
            }
        ),
    );
    if online.is_none() {
        log("WARN", "**** SERVER IS RUNNING IN OFFLINE/INSECURE MODE!");
        log(
            "WARN",
            "The server will make no attempt to authenticate usernames. Beware.",
        );
        log(
            "WARN",
            "While this makes the game possible to play without internet access, it also opens up the ability for hackers to connect with any username they choose.",
        );
        log(
            "WARN",
            "To change this, set \"online-mode\" to \"true\" in the server.properties file.",
        );
    }
    Ok(online)
}

fn prepare_user_lists(props: &ServerProperties, world_dir: &Path) -> bool {
    // DedicatedServer.initServer: convertOldUsers, then the name cache saved
    // when it says so, then areOldUserlistsRemoved, which stops the start.
    if convert_old_users(props, world_dir)
        && let Some(cache) = USER_CACHE.lock().unwrap().as_ref()
    {
        cache.save();
    }
    let left = horizon_server_files::old_users::old_userlists_left_in(Path::new("."));
    if !left.is_empty() {
        log(
            "WARN",
            "**** FAILED TO START THE SERVER AFTER ACCOUNT CONVERSION!",
        );
        log(
            "WARN",
            "** please remove the following files and restart the server:",
        );
        for name in left {
            log("WARN", &format!("* {name}"));
        }
        return false;
    }
    true
}
