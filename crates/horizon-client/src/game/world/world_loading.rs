//! Prepare local worlds without blocking the window's event loop.
use super::*;
use horizon_client::modgen::LevelGenerator;
use horizon_client::vanillagen::TerrainResources;
use horizon_world::item_defaults::ItemData;
use horizon_world::worldgen::overrides::WorldgenOverrides;

pub(super) struct WorldRequest {
    pub save_root: PathBuf,
    pub folder: String,
    pub name: Option<String>,
    pub seed: Option<i64>,
    pub creative: bool,
    pub create: Option<horizon_client::title::WorldOptions>,
    /// First-run dedicated pack configuration, before the first level.dat exists.
    pub initial_packs: Option<horizon_client::datapack::InitialPackSelection>,
    pub rule_registry: Arc<horizon_client::gamerules::RuleRegistry>,
    /// The account the world opens under, for an integrated server
    /// (`IntegratedServer.getSingleplayerProfile`): its name and UUID.
    owner: Option<(String, u128)>,
    /// Optional dedicated-server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    feature_seed_salt: i64,
    /// Optional server salt for frontier-safe structure placement (`horizon-structure-seed-salt`).
    structure_seed_salt: i64,
    /// The world's lock, when the caller has taken it already.
    session_lock: Option<horizon_client::save::SessionLock>,
}

pub(super) struct PreparedWorld {
    pub save_root: PathBuf,
    /// The levels' shapes, from the world's dimension types.
    pub shapes: horizon_client::chunk::LevelShapes,
    pub level: Level,
    pub world: World,
    pub biomes: Arc<Biomes>,
    pub streaming: Streaming,
    pub save: Arc<SaveDir>,
    pub session_lock: horizon_client::save::SessionLock,
    pub rand_sequences: horizon_client::random_sequences::RandomSequences,
    pub locator: Option<Arc<VanillaTerrain>>,
    pub loot: horizon_client::structure_blocks::LootSnapshot,
    /// The built-in data pack's registry files, for the check of the world's selected packs.
    pub registry_files: Option<functions::PreparedFiles>,
    /// The owner's offline UUID and the account's, when an older world moved its
    /// owner at open (`playerdata::migrate_owner`): entities migrate as they load.
    pub owner_migration: Option<(u128, u128)>,
}

/// The dedicated server's `Main` takes level.dat_old without asking
/// (`getUnfixedDataTagWithFallback`): there is no world list to recover from. The integrated
/// server's world opens from that list, which offers the recovery instead, whatever the launch
/// configuration says.
fn fall_back_to_level_dat_old_without_asking(
    role: execution_role::ExecutionRole,
    save_root: &std::path::Path,
    folder: &str,
) {
    if role.is_dedicated_server() && horizon_client::save::fall_back_to_level_dat_old(save_root) {
        log::warn!("Horizon: level.dat of \"{folder}\" did not read; level.dat_old took its place");
    }
}

impl WorldRequest {
    pub fn new(
        folder: &str,
        name: Option<&str>,
        seed: Option<i64>,
        creative: bool,
        create: Option<&horizon_client::title::WorldOptions>,
        rule_registry: Arc<horizon_client::gamerules::RuleRegistry>,
    ) -> Result<Self> {
        Ok(Self {
            save_root: std::env::current_dir()?.join("saves").join(folder),
            folder: folder.to_owned(),
            name: name.map(str::to_owned),
            seed,
            creative,
            create: create.cloned(),
            initial_packs: None,
            rule_registry,
            owner: None,
            feature_seed_salt: 0,
            structure_seed_salt: 0,
            session_lock: None,
        })
    }

    pub fn with_session_lock(mut self, lock: horizon_client::save::SessionLock) -> Self {
        self.session_lock = Some(lock);
        self
    }

    pub fn with_structure_seed_salt(mut self, salt: i64) -> Self {
        self.structure_seed_salt = salt;
        self
    }

    /// The account this world opens under (`IntegratedServer.getSingleplayerProfile`):
    /// a world older builds made under the offline profile moves its owner to it at
    /// open. A dedicated server has no single-player owner and leaves it unset.
    pub fn owned_by(mut self, player: &str, owner: u128) -> Self {
        self.owner = Some((player.to_owned(), owner));
        self
    }

    /// Optional dedicated-server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    pub fn with_feature_seed_salt(mut self, salt: i64) -> Self {
        self.feature_seed_salt = salt;
        self
    }

    pub fn prepare(
        self,
        res: &Resources,
        pack: &PackResources,
        options: &Options,
        settings: &Settings,
        upgrade: &horizon_world::datafix::progress::UpgradeProgress,
    ) -> Result<PreparedWorld> {
        let _prepare_step = startup::step("world.prepare");
        // Before anything saved is read: the blocks and items of mods since removed.
        horizon_client::save::level_mods::install_replacements(
            &self.save_root,
            &horizon_client::save::level_mods::Loaded::now(),
        );
        // Prepare the shared loot snapshot before spawn chunks and server gameplay start.
        // Container loading only installs pending tags; first inventory access uses this data.
        // Every world opens here: on the server thread, on a dedicated server.
        let loot = || {
            horizon_client::structure_blocks::loot_data(
                &options.resources,
                &horizon_world::loot::PackOverlay::NONE,
                res.item_defaults(),
            );
        };
        // The live features (bone meal's and saplings') are installed by `prepare_world`, over
        // the world's own data packs.
        if res.threads() <= 1 {
            loot();
            return self.prepare_world(res, pack, options, settings, upgrade);
        }
        // The loot data and the built-in pack's registry files do not need the world: they load
        // beside it (the generator's decoration keeps one core busy) and are done before it opens.
        std::thread::scope(|scope| {
            let loot = horizon_guest_stack::builder()
                .spawn_scoped(scope, loot)
                .expect("loot loader thread");
            let registry_files = horizon_guest_stack::builder()
                .spawn_scoped(scope, || {
                    startup::time("world.registry_files", || {
                        functions::PreparedFiles::read(&pack.data_source)
                    })
                })
                .expect("registry file loader thread");
            let prepared = self.prepare_world(res, pack, options, settings, upgrade);
            loot.join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            let registry_files = registry_files
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            prepared.map(|prepared| PreparedWorld {
                registry_files: Some(registry_files),
                ..prepared
            })
        })
    }

    fn prepare_world(
        self,
        res: &Resources,
        pack: &PackResources,
        options: &Options,
        settings: &Settings,
        upgrade: &horizon_world::datafix::progress::UpgradeProgress,
    ) -> Result<PreparedWorld> {
        let Self {
            save_root,
            folder,
            name,
            seed,
            creative,
            create,
            initial_packs,
            rule_registry,
            owner,
            feature_seed_salt,
            structure_seed_salt,
            session_lock,
        } = self;
        let name = name.as_deref();
        horizon_client::biome::Biomes::forget_missing_warnings();
        let create = create.map(|mut create| {
            create.set_additional_data_packs(pack.additional_data.clone());
            create
        });
        let create = create.as_ref();
        // `validateAndCreateAccess`: a world opened without the world list (from the command
        // line, by a dedicated server) is refused when it holds a symbolic link, as one opened
        // from the list is, so no write goes through a link. Its lock is taken before anything
        // else: what follows upgrades and moves files another process may have open.
        horizon_client::title::world_management::validate_world_folder(&save_root)?;
        let session_lock = match session_lock {
            Some(lock) => lock,
            None => horizon_client::save::SessionLock::acquire(&save_root)?,
        };
        // openWorldLoadLevelData: level data that does not read is RecoverWorldDataScreen's to
        // handle (the title screen shows it); a world opened another way must not become a
        // new one with a random seed under the same name.
        horizon_client::save::require_no_conversion_journal(&save_root)?;
        fall_back_to_level_dat_old_without_asking(options.execution_role, &save_root, &folder);
        if let Some(issue) = horizon_client::save::level_data_needs_recovery(&save_root) {
            let why = match issue {
                horizon_client::save::DatIssue::Missing => "level.dat is missing".to_owned(),
                horizon_client::save::DatIssue::Unreadable(why) => why,
            };
            if horizon_client::save::is_native_world(&save_root) {
                return Err(format!(
                    "Failed to load native world \"{folder}\": {why}. Restore a whole-world backup."
                )
                .into());
            }
            return Err(format!(
                "Failed to load world \"{folder}\": its level data does not read ({why}). \
                 Open it from the world list to try restoring level.dat_old."
            )
            .into());
        }
        // LevelSummary.isCompatible, which the dedicated server's `Main` checks before it fixes
        // a world: a world from another series is refused, never upgraded in place.
        if let Some(version) = horizon_client::save::incompatible_version(&save_root)
            && !horizon_client::save::native_creation_needs_metadata(&save_root)?
        {
            let version = if version.is_empty() {
                "unknown".to_owned()
            } else {
                version
            };
            return Err(format!(
                "Failed to load world \"{folder}\": it was last played in version {version}, \
                 which cannot be opened in this version."
            )
            .into());
        }
        upgrade_world(&save_root, options, upgrade)?;
        horizon_client::save::migrate_legacy(&save_root)?;
        horizon_client::save::dedicated_world_needs_creation(&save_root)?;
        // A world Paper saved keeps the seed, rules, weather and clocks under the Overworld only.
        horizon_world::datafix::files::adopt_dimension_saved_data(&save_root)
            .map_err(|e| format!("reading {}'s saved data: {e}", save_root.display()))?;
        // RandomSequences: the world's data/minecraft/random_sequences.dat.
        let rand_sequences = super::trading::read_random_sequences(&save_root);
        let existing = Level::try_read_with_registry(
            &save_root,
            rule_registry.clone(),
            !options.execution_role.is_dedicated_server(),
        )
        .map_err(horizon_client::lan::playerdata::load_failure)?;
        let created = existing.is_none();
        // Before anything below changes the world's files: a level whose range would cut its saved
        // chunks refuses the whole world.
        let saved_settings = horizon_client::save::world_gen_settings(&save_root);
        let mut saved_shapes = None;
        if let Some(level) = &existing {
            let (shapes, overrides) = read_level_shapes(
                &save_root,
                &options.resources,
                res.biomes(),
                &level.enabled_features,
                &pack.additional_data,
                saved_settings.as_ref(),
                None,
            );
            horizon_client::save::check_saved_ranges(&save_root, &shapes)
                .map_err(|why| format!("Failed to load world \"{folder}\": {why}"))?;
            // Without saved settings the level gets new ones below, which its shapes read.
            saved_shapes = saved_settings.is_some().then_some((shapes, overrides));
        }
        let fallback_seed = || {
            seed.unwrap_or_else(|| {
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as u64);
                (t ^ (t >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as i64
            })
        };
        let level = existing.unwrap_or_else(|| Level {
            name: name.unwrap_or(&folder).to_owned(),
            // WorldOptions.randomSeed when no seed was given.
            seed: fallback_seed(),
            creative,
            day_time: 0,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            rule_registry,
            ..Level::default()
        });
        let mut level = level;
        // `IntegratedServer.setSingleplayerProfile`: a world older Horizon builds made
        // under the offline profile moves its owner to the account at open — the player
        // file, its `UUID` and level.dat's `singleplayer_uuid`. Its entities follow as
        // their chunks load (`owner_migration`, `entity_nbt::migrate_player_uuid`).
        let account = owner.as_ref().map(|(_, account)| *account);
        let mut migration = None;
        let owner_migration = if let Some((player, account)) = owner {
            let old = horizon_protocol::crypto::offline_uuid(&player);
            if created {
                level.player_uuid = Some(horizon_client::lan::playerdata::uuid_ints(account));
            } else {
                migration = horizon_client::lan::playerdata::prepare_owner_migration(
                    &save_root, &level, old, account,
                )
                .map_err(horizon_client::lan::playerdata::load_failure)?;
            }
            (old != account).then_some((old, account))
        } else {
            None
        };
        // CreateWorldScreen's choices, before streaming reads the generator.
        if created && let Some(o) = create {
            level.hardcore = o.hardcore;
            level.difficulty = horizon_client::title::DIFFICULTIES[o.difficulty()].into();
            level.allow_commands = Some(o.commands(creative));
            o.write_world_gen(&save_root, level.seed)?;
            // The DataPackConfig the screen chose: the picked packs on,
            // everything else disabled — the built-in pack and the feature packs
            // left out, and the world packs the Data Packs screen held back
            // (`install` copies every pack of the folder, selected or not).
            let packs = horizon_client::datapack::feature_packs(&options.resources);
            level.data_packs = Some({
                let mut disabled: Vec<String> = std::iter::once("vanilla".to_owned())
                    .chain(packs.iter().map(|p| p.id.clone()))
                    .filter(|f| !o.data_packs.contains(f))
                    .collect();
                // The packs installed in the new world (`install` copies every
                // pack of the Create World folder there, selected or not; the
                // folder itself is already gone by the time this runs).
                disabled.extend(
                    horizon_client::datapack::discover(&save_root)
                        .iter()
                        .map(|p| p.id.clone())
                        .filter(|id| !o.data_packs.contains(id)),
                );
                (o.data_packs.clone(), disabled)
            });
            // WorldDataConfiguration's `enabled_features`: the flags of the
            // picked feature packs over vanilla's (`FeatureFlags.REGISTRY`'s
            // codec writes the whole set, `minecraft:vanilla` included, and
            // omits the tag when it is the default).
            level.enabled_features = o.enabled_features(&options.resources).into();
            // CreateWorldScreen copies the edited rules with the final flags,
            // even when the player never opened the rules screen.
            level.game_rules = o
                .rules
                .copy_with_features(&level.enabled_features)
                .by_name();
        }
        if created && let Some(packs) = initial_packs {
            level.data_packs = Some((packs.enabled, packs.disabled));
            level.enabled_features = packs.features.into();
        }
        // Worlds made without the Create New World screen (--world, the
        // control socket) take its default: commands on for Creative only.
        if created {
            level.allow_commands.get_or_insert(creative);
        }
        resolve_world_gen_snapshot(
            &save_root,
            &mut level,
            created,
            fallback_seed,
            res,
            pack,
            options,
        );
        // A new world's pack selection lives in memory until the first metadata write.
        // Resolve its opening level against those packs first, so a rejected generator
        // does not publish dimensions or create level.dat (including a native guard).
        let (shapes, overrides) = saved_shapes.unwrap_or_else(|| {
            read_level_shapes(
                &save_root,
                &options.resources,
                res.biomes(),
                &level.enabled_features,
                &pack.additional_data,
                level.world_gen_settings.as_ref(),
                if created {
                    level.data_packs.as_ref()
                } else {
                    None
                },
            )
        });
        // Do not let the flat-generator fallback swallow a selected pack's codec error.
        overrides.validate_fill_layers(&pack.assets.registry)?;
        // A newer account file can put the player in a different dimension. Validate
        // that level before moving either profile or rewriting the world's metadata.
        let migrated_dimension = migration.as_ref().and_then(|m| m.dimension());
        let starting_dimension = options
            .dimension
            .as_deref()
            .or(migrated_dimension.as_deref())
            .unwrap_or(&level.dimension);
        let first = if shapes.has(starting_dimension) {
            starting_dimension
        } else {
            Dim::Overworld.id()
        };
        let generator = initial_mod_generator(
            first,
            &overrides,
            &level,
            options,
            res,
            pack,
            shapes.overworld,
        )?;
        if let Some(migration) = migration {
            migration.apply(&save_root, &mut level)?;
            log::info!(
                "Horizon: {folder} was made under the offline profile and its owner moved to the account's UUID"
            );
        }
        // `MinecraftServer.saveAllChunks` names the profile's own file on every save
        // (`saveDataTag(worldData, getSingleplayerProfile().id())`): a world with no owner
        // yet (a vanilla server's, a Realms download) belongs to the account too, so the
        // first autosave writes the account's player file and not a second one for the
        // placeholder `offline_uuid("Player")`.
        if let Some(account) = account
            && level.player_uuid.is_none()
        {
            level.player_uuid = Some(horizon_client::lan::playerdata::uuid_ints(account));
        }
        if let Some(d) = &options.dimension {
            level.dimension = d.clone();
            level.position = None;
        }
        // The biome regions are fixed before any chunk generates: a new world records the
        // installed mods' regions; an existing one opens only with a record that reads and a
        // recorded choice for each missing mod's region.
        if created {
            horizon_client::save::biome_regions::create(&save_root)?;
        } else {
            horizon_client::save::biome_regions::open(&save_root)
                .map_err(|why| format!("Failed to load world \"{folder}\": {why}"))?;
        }
        // Choose storage before the first metadata write: native worlds reserve
        // level.dat for their guard. Generation below reads the selected data
        // packs and features from the world's real metadata in either format.
        horizon_client::save::prepare_world_storage(
            &save_root,
            &mut level,
            created,
            std::env::var("HORIZON_NATIVE_CHUNKS").is_ok_and(|value| value == "1"),
        )?;
        // Persist new metadata on the worker too, before publishing the world, and before
        // the generation below reads the world's data pack selection and features from it:
        // a new world's `DataPacks` (Create World's `DataPackConfig`, which `WorldLoader`
        // loads the new world's registries with) are only in `level` until then. A native
        // world's `level.dat` is the guard `prepare_world_storage` just wrote, so the
        // absence that means "write it" is the real metadata file's.
        if !horizon_client::save::level_dat_path(&save_root).exists() {
            level.write(&save_root)?;
        }
        // Bone meal's and saplings' features, over the world's data packs like its generator:
        // a pack's tree is a feature here too. The same entries, so the bundle loads once.
        growth::install_live_features(
            res,
            pack,
            options,
            &live_feature_overrides(
                &save_root,
                &options.resources,
                res.biomes(),
                &level.enabled_features,
                &pack.additional_data,
            ),
        );
        install_level_shapes(&overrides, &shapes, &options.resources);
        drop(overrides);
        Dim::set_extra(shapes.extra().iter().map(|level| level.id));
        let dim = Dim::from_id(&level.dimension);
        let shape = shapes.get(dim.id());
        let streaming_step = startup::step("world.make_streaming");
        let loot = horizon_client::structure_blocks::LootSnapshot::default();
        let biomes = packed_biomes(
            &save_root,
            &options.resources,
            res.biomes(),
            &level.enabled_features,
            &pack.additional_data,
        );
        let alias = horizon_core::chunk_alias::LevelAlias::new(
            super::chunk_alias::level_chunk_alias_for(dim.id(), level.seed),
        );
        let (mut streaming, save, locator, generator_type) = make_streaming(
            res,
            pack,
            options,
            settings,
            &save_root,
            dim,
            shape,
            horizon_world::worldgen::decoration::DecorationSeeds::salted(
                level.seed,
                feature_seed_salt,
            ),
            structure_seed_salt,
            &level.enabled_features,
            biomes.clone(),
            LevelSource::Initial(generator),
            None,
            &alias,
            level.world_gen_settings.as_ref(),
            None,
        )?;
        if !created
            && options.execution_role.is_dedicated_server()
            && dim == Dim::Overworld
            && let Some(terrain) = &locator
        {
            let [x, _, z] = level.spawn.unwrap_or_default();
            terrain.warm_camp_maps(
                &save,
                horizon_core::position::ChunkPos::new(x.floor() as i32 >> 4, z.floor() as i32 >> 4),
            );
        }
        drop(streaming_step);
        streaming.radius = if options.execution_role.is_dedicated_server() {
            -1
        } else {
            settings.render_distance
        };
        let mut world = Game::world_for_mods(res.facts().air, level.seed);
        world.attachments = save.load_attachments();
        world.shape = shape;
        world.set_alias(alias);
        world.generator_type = Some(generator_type);
        world.fast_lava = horizon_world::dimension_type::DimensionFacts::of_level(
            horizon_core::LevelKey::parse(dim.id()).unwrap_or(horizon_core::LevelKey::OVERWORLD),
        )
        .fast_lava;
        world.game_time = level.time;
        world.day_time = options.time.unwrap_or(level.day_time);
        world.end_clock = level.end_clock.unwrap_or(level.time);
        world.weather = level.weather;
        if let Some(w) = options.weather.as_deref() {
            // /weather: clear, rain or thunder for a long duration.
            let (rain, thunder) = (w != "clear", w == "thunder");
            world.weather = horizon_client::world::Weather {
                clear_time: if w == "clear" { 6000 } else { 0 },
                rain_time: 6000,
                thunder_time: 6000,
                raining: rain,
                thundering: thunder,
                rain_level: if rain { (1.0, 1.0) } else { (0.0, 0.0) },
                thunder_level: if thunder { (1.0, 1.0) } else { (0.0, 0.0) },
            };
        }

        Ok(PreparedWorld {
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
            registry_files: None,
            owner_migration,
        })
    }
}

/// Opens an old dedicated-server world while reporting the management protocol's world-upgrade
/// lifecycle. Integrated worlds keep their existing progress path because there is no supervisor
/// management server to notify.
pub(in crate::game) fn upgrade_world(
    save_root: &std::path::Path,
    options: &Options,
    upgrade: &horizon_world::datafix::progress::UpgradeProgress,
) -> Result<()> {
    let notify = options.execution_role.is_dedicated_server()
        && horizon_client::save::needs_world_upgrade(save_root);
    if !notify {
        return horizon_client::save::upgrade_older_world_with(save_root, upgrade);
    }

    crate::game::dedicated::record_world_upgrade("world_upgrade_started", serde_json::json!({}));
    crate::game::dedicated::record_world_upgrade(
        "world_upgrade_progress",
        serde_json::json!({ "progress": 0.0 }),
    );
    let stop = std::sync::atomic::AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        let _stop_on_panic = crate::game::dedicated::StopUpgradeWatcher::new(&stop);
        let watcher = horizon_guest_stack::builder()
            .spawn_scoped(scope, || {
                let mut last_progress = 0.0;
                let mut last_sent = std::time::Instant::now();
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let progress = upgrade.total_file_fix_stats().progress();
                    let now = std::time::Instant::now();
                    if progress > last_progress
                        && now.duration_since(last_sent) >= std::time::Duration::from_secs(1)
                    {
                        crate::game::dedicated::record_world_upgrade(
                            "world_upgrade_progress",
                            serde_json::json!({ "progress": progress }),
                        );
                        last_progress = progress;
                        last_sent = now;
                    }
                }
            })
            .expect("world upgrade progress watcher");
        let result = horizon_client::save::upgrade_older_world_with(save_root, upgrade);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        watcher.join().expect("world upgrade progress watcher");
        result
    });

    match result {
        Ok(()) => {
            crate::game::dedicated::record_world_upgrade(
                "world_upgrade_finished",
                serde_json::json!({}),
            );
            Ok(())
        }
        Err(error) => {
            // Do not expose the server's filesystem path through the management protocol.
            log::error!("dedicated world upgrade failed: {error}");
            crate::game::dedicated::record_world_upgrade(
                "world_upgrade_failed",
                serde_json::json!({ "reason": "World upgrade failed" }),
            );
            Err(error)
        }
    }
}

/// Keep the failure category across the preparation and server threads.
/// Only pack and level-stem errors can be retried with a different selection.
#[derive(Debug)]
pub(super) enum OpenFailure {
    DataPacks(String),
    Other(String),
}

impl OpenFailure {
    pub(super) fn classify(error: Box<dyn std::error::Error>) -> Self {
        use mod_api::__private::reload::ReloadStageError;
        let error = match error.downcast::<Self>() {
            Ok(failure) => return *failure,
            Err(error) => error,
        };
        if matches!(
            error.downcast_ref::<ReloadStageError>(),
            Some(ReloadStageError::DataSource(_))
        ) || error.is::<horizon_world::worldgen::DecodeError>()
        {
            Self::DataPacks(error.to_string())
        } else {
            Self::Other(error.to_string())
        }
    }
}

impl std::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DataPacks(message) | Self::Other(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for OpenFailure {}

pub(super) struct WorldLoader {
    handle: JoinHandle<std::result::Result<PreparedWorld, OpenFailure>>,
}

impl WorldLoader {
    /// Prepare the world on its own thread. `upgrade` is what its upgrade has done
    /// (`UpgradeProgress`), which the window's `FileFixerProgressScreen` shows while the
    /// file fixers run, and where its Cancel stops them.
    pub fn start(
        request: WorldRequest,
        res: Arc<Resources>,
        pack: PackResources,
        options: Options,
        settings: Settings,
        upgrade: Arc<horizon_world::datafix::progress::UpgradeProgress>,
    ) -> Result<Self> {
        let handle = horizon_guest_stack::builder()
            .name("World initialization".into())
            .spawn(move || {
                request
                    .prepare(&res, &pack, &options, &settings, &upgrade)
                    .map_err(OpenFailure::classify)
            })?;
        Ok(Self { handle })
    }

    pub fn finish(self) -> Result<PreparedWorld> {
        self.handle
            .join()
            .map_err(|_| "world initialization worker panicked")?
            .map_err(Into::into)
    }
}

/// How long the preloaded world data outlives the world screens: a player
/// who goes back to the title or to Multiplayer and opens no world for this
/// long gets the memory back.
const PRELOAD_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

enum Preload {
    Idle,
    /// Read, or being read, on the "World data preload" thread. `left`: when
    /// the player last left the world screens.
    Started {
        thread: std::thread::JoinHandle<()>,
        left: Option<std::time::Instant>,
    },
    /// A world opened: the data is the world's now, and stays.
    Used,
}

static PRELOAD: std::sync::Mutex<Preload> = std::sync::Mutex::new(Preload::Idle);

/// Each frame of the title: read what every world opening loads and keeps
/// for the rest of the process (the worldgen bundle, the loot tables and the
/// registries the server sends) on a helper thread while the player is on the
/// world screens (`on_world_screens`: Singleplayer, Create World and their
/// dialogs), so it overlaps the time spent choosing a world. A world opened
/// meanwhile waits for the part being read instead of reading it again. Not
/// at the title screen itself: many players only go to Multiplayer, and
/// small machines need the memory. Dropped after `PRELOAD_KEPT` away from
/// the world screens without a world opening.
pub(super) fn preload_world_data(
    on_world_screens: bool,
    resources: &std::path::Path,
    data_source: &horizon_assets::resource_source::ResourceSource,
    registry: &horizon_world::registry::BlockRegistry,
    item_data: &Arc<ItemData>,
) {
    let mut preload = PRELOAD.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *preload {
        Preload::Used => {}
        Preload::Idle if on_world_screens => {
            let resources = resources.to_owned();
            let data_source = data_source.clone();
            let item_data = Arc::clone(item_data);
            let registry = registry.clone();
            let spawned = horizon_guest_stack::builder()
                .name("World data preload".into())
                .spawn(move || {
                    horizon_threads::behind_server();
                    // Errors are left for the world opening to report.
                    if let Ok(data) = horizon_client::vanillagen::shared_data_from(
                        &resources.join("worldgen"),
                        &Default::default(),
                        &registry,
                        &data_source,
                    ) {
                        // The Overworld's feature decoration, which every
                        // seed shares: about 140 ms off opening the world.
                        let _step = startup::step("worldgen.decoration");
                        let _ = data.prepare_decoration("minecraft:normal", "minecraft:overworld");
                    }
                    // The loot data's item tables and the server's data both
                    // read the recipe folder: held here, it is read once.
                    let _recipe_files =
                        horizon_client::json_folder::read(&resources.join("data/minecraft/recipe"));
                    // The preload is the game's own data; the world's packs'
                    // tables are built when it opens (finish_open_world).
                    let _ = horizon_client::structure_blocks::loot_data(
                        &resources,
                        &horizon_world::loot::PackOverlay::NONE,
                        item_data.defaults(),
                    );
                });
            match spawned {
                Ok(thread) => *preload = Preload::Started { thread, left: None },
                Err(e) => log::warn!("Horizon: world data preload: {e}"),
            }
        }
        Preload::Idle => {}
        Preload::Started { left, .. } if on_world_screens => *left = None,
        Preload::Started { thread, left } => {
            let left = *left.get_or_insert_with(std::time::Instant::now);
            if left.elapsed() >= PRELOAD_KEPT && thread.is_finished() {
                horizon_client::vanillagen::forget_shared_data();
                horizon_client::structure_blocks::forget_loot_data();
                super::lan::sync::forget_sync_data();
                super::lan::sync::forget_server_sources();
                horizon_threads::release_free_memory();
                *preload = Preload::Idle;
                log::info!("Horizon: preloaded world data dropped, no world opened");
            }
        }
    }
}

/// A launch that names a world (`--world`, `--quickPlaySingleplayer`, a
/// dedicated server's level): the same preload, started as soon as the block registry and the biomes are
/// loaded, so it overlaps the rest of the startup instead of the world's
/// opening. Read for the world's own data packs and preset, the bundle and
/// decoration `make_streaming` asks for; a world they don't fit (one its
/// upgrade rewrites) reads its own when it opens.
pub(super) fn preload_launch_world(
    folder: &str,
    resources: &std::path::Path,
    data_source: &horizon_assets::resource_source::ResourceSource,
    registry: &horizon_world::registry::BlockRegistry,
    biomes: Arc<horizon_client::biome::Biomes>,
    item_data: Arc<ItemData>,
    additional: &[Arc<horizon_client::datapack::DataPack>],
) {
    let mut preload = PRELOAD.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*preload, Preload::Idle) {
        return;
    }
    let Ok(dir) = std::env::current_dir() else {
        return;
    };
    // A dedicated server's full path replaces both.
    let world_root = dir.join("saves").join(folder);
    if horizon_client::save::has_conversion_journal(&world_root) {
        return;
    }
    let resources = resources.to_owned();
    let data_source = data_source.clone();
    let additional = additional.to_vec();
    // Before the server's start goes on, which takes its setup.
    let level_type = crate::game::dedicated::setup_level_type();
    // A mod may only be ready to shape a level's terrain when the level opens.
    let new_world = crate::game::dedicated::setup_new_world()
        .filter(|_| {
            horizon_threads::jobs::pool().threads() > 1
                && horizon_mod_package::enabled::EnabledMods::read(&resources)
                    .is_ok_and(|mods| mods.is_empty())
        })
        .map(horizon_client::vanillagen::ahead::announce);
    let registry = registry.clone();
    let spawned = horizon_guest_stack::builder()
        .name("World data preload".into())
        .spawn(move || {
            // Not behind the server: the world's opening waits for it.
            let _step = startup::step("world.preload");
            let started = std::time::Instant::now();
            // Refused at its opening, so not read through its links here either. On this
            // thread, so walking a large world costs the start nothing.
            if horizon_client::title::world_management::validate_world_folder(&world_root).is_err()
            {
                return;
            }
            // Errors are left for the world opening to report. The world's
            // flags from its level.dat: the feature packs a flag forces on.
            let enabled_features = horizon_client::save::Level::read(&world_root)
                .map(|l| l.enabled_features)
                .unwrap_or_default();
            // The entries the world's opening reads, over its packs' biomes.
            let overrides = live_feature_overrides(
                &world_root,
                &resources,
                &biomes,
                &enabled_features,
                &additional,
            );
            if let Ok(data) = horizon_client::vanillagen::shared_data_from(
                &resources.join("worldgen"),
                &overrides,
                &registry,
                &data_source,
            ) {
                std::thread::scope(|scope| {
                    let features = horizon_guest_stack::builder()
                        .name("World features preload".into())
                        .spawn_scoped(scope, || {
                            let _step = startup::step("world.live_features");
                            growth::preload_live_features(
                                &resources,
                                &registry,
                                &data_source,
                                &overrides,
                            );
                        });
                    if let Err(e) = features {
                        log::warn!("Horizon: world features preload: {e}");
                    }
                    // A new world has no settings yet: a dedicated server's are made from its
                    // `level-type`.
                    let preset = horizon_client::save::world_gen_settings(&world_root)
                        .is_none()
                        .then_some(level_type)
                        .flatten()
                        .unwrap_or_else(|| {
                            horizon_client::save::WorldGen::preset(&world_root).to_owned()
                        });
                    {
                        let _step = startup::step("worldgen.decoration");
                        // As the opening does with a preset no pack has.
                        if data
                            .prepare_decoration(&preset, "minecraft:overworld")
                            .is_err()
                        {
                            let _ =
                                data.prepare_decoration("minecraft:normal", "minecraft:overworld");
                        }
                    }
                    if let Some(world) = new_world {
                        world.start(data);
                    }
                });
            }
            // As in `preload_world_data`: the loot data and the server's
            // data share one read of the recipe folder.
            let _recipe_files =
                horizon_client::json_folder::read(&resources.join("data/minecraft/recipe"));
            let _ = horizon_client::structure_blocks::loot_data(
                &resources,
                &horizon_world::loot::PackOverlay::NONE,
                item_data.defaults(),
            );
            log::info!(
                "Horizon: world data preloaded for the launch's world in {} ms",
                started.elapsed().as_millis()
            );
        });
    match spawned {
        Ok(thread) => *preload = Preload::Started { thread, left: None },
        Err(e) => log::warn!("Horizon: world data preload: {e}"),
    }
}

/// A world opens: what `preload_world_data` read is the world's from now on.
pub(super) fn world_data_used() {
    *PRELOAD.lock().unwrap_or_else(|e| e.into_inner()) = Preload::Used;
}

/// A world closed back to the title: the bundle and loot tables were let go
/// (`Game::give_back_memory_after_world_close`), so the preload is idle again and the title
/// behaves as a fresh one — the world screens start a new preload, and a
/// world opened meanwhile reads what it needs (#19332). A preload still
/// reading (a world never opened) is left alone.
pub(super) fn world_data_released() {
    release_preload(&mut PRELOAD.lock().unwrap_or_else(|e| e.into_inner()));
}

/// `world_data_released` on a given state, so a test can check it without the shared one.
fn release_preload(preload: &mut Preload) {
    if matches!(*preload, Preload::Used) {
        *preload = Preload::Idle;
    }
}

/// A server's world opens: the loot tables its first placed block or broken
/// container needs (`loot_data`) are read on a helper thread while the
/// connection is made, so the game thread never waits on them (~0.6 s on a
/// phone). Kept from then on, as a local world keeps them.
pub(super) fn preload_server_loot(resources: &std::path::Path, item_data: &Arc<ItemData>) {
    world_data_used();
    if horizon_client::structure_blocks::loaded_loot_data(item_data.defaults()).is_some() {
        return;
    }
    let resources = resources.to_owned();
    let item_data = Arc::clone(item_data);
    let spawned = horizon_guest_stack::builder()
        .name("Loot preload".into())
        .spawn(move || {
            horizon_threads::behind_server();
            let _ = horizon_client::structure_blocks::loot_data(
                &resources,
                &horizon_world::loot::PackOverlay::NONE,
                item_data.defaults(),
            );
        });
    if let Err(e) = spawned {
        log::warn!("Horizon: loot preload: {e}");
    }
}

/// The game's biomes with the world's enabled packs over them, from the same
/// pack list its worldgen is built from (`WorldgenOverrides` keeps only the
/// biomes this table knows).
pub(super) fn packed_biomes(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    base: &Arc<horizon_client::biome::Biomes>,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> Arc<horizon_client::biome::Biomes> {
    let packs = super::pack_finders::data_repository(world_root, resources, additional);
    let saved = horizon_client::save::data_pack_selection(world_root);
    let enabled = horizon_client::datapack::enabled_ids(saved.as_ref(), &packs, enabled_features);
    let enabled: Vec<_> = enabled
        .iter()
        .filter_map(|id| packs.iter().find(|p| &p.id == id))
        .collect();
    biomes_for_packs(resources, base, &enabled)
}

pub(super) fn biomes_for_packs(
    resources: &std::path::Path,
    base: &Arc<horizon_client::biome::Biomes>,
    enabled: &[&horizon_client::datapack::DataPack],
) -> Arc<horizon_client::biome::Biomes> {
    let (overrides, _) = horizon_client::datapack::worldgen_overrides(enabled, |_| true);
    // The mods' spawns too: their biome modifiers go over the packs' biomes.
    let overrides = horizon_client::vanillagen::biome_modifiers_over_packs(
        &resources.join("worldgen"),
        &overrides,
    )
    .unwrap_or(overrides);
    let packed: Vec<(String, serde_json::Value)> = overrides
        .entries("biomes")
        .filter_map(|(id, json)| Some((id.to_owned(), serde_json::from_str(json).ok()?)))
        .collect();
    if packed.is_empty() {
        return base.clone();
    }
    Arc::new(base.with_packs(packed.iter().map(|(i, v)| (i.as_str(), v))))
}
/// The worldgen entries the world's generator reads, for the live feature
/// registry: the same biome table and packs as `make_streaming`'s, so both share
/// one loaded bundle.
fn live_feature_overrides(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    base: &Arc<horizon_client::biome::Biomes>,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> horizon_world::worldgen::overrides::WorldgenOverrides {
    let biomes = packed_biomes(world_root, resources, base, enabled_features, additional);
    worldgen_overrides_of(world_root, resources, &biomes, enabled_features, additional).0
}
/// The Create screen's chosen packs' worldgen entries over the game's own
/// (`applyNewPackConfig` reloads the world with the new pack config): the
/// packs the temp folder and the resources root hold, the selection the
/// Create screen made.
pub(super) fn creation_worldgen_overrides(
    pack_dir: Option<&std::path::Path>,
    resources: &std::path::Path,
    data_packs: &[String],
    biomes: &horizon_client::biome::Biomes,
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> horizon_world::worldgen::overrides::WorldgenOverrides {
    let empty = std::path::PathBuf::new();
    let packs =
        super::pack_finders::data_repository(pack_dir.unwrap_or(&empty), resources, additional);
    let enabled: Vec<_> = data_packs
        .iter()
        .filter_map(|id| packs.iter().find(|p| &p.id == id))
        .collect();
    let (overrides, _) =
        horizon_client::datapack::worldgen_overrides_in(resources, &enabled, |b| {
            biomes.contains(b)
        });
    overrides
}
/// The worldgen entries of the world's enabled data packs, logging what
/// the generator leaves out of them.
fn world_worldgen_overrides(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    biomes: &horizon_client::biome::Biomes,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> horizon_world::worldgen::overrides::WorldgenOverrides {
    let (overrides, warnings) =
        worldgen_overrides_of(world_root, resources, biomes, enabled_features, additional);
    for warning in warnings {
        log::warn!("Horizon: data pack worldgen: {warning}");
    }
    overrides
}

use super::world_gen_snapshot::{resolve_world_gen_snapshot, worldgen_overrides_with_selection};

/// Resolve level shapes and sea levels using the same snapshot as terrain generation:
/// their dimension types, the world's enabled packs' stems, then saved preset/editor
/// stems, over vanilla's. A refused type keeps the vanilla shape, with a warning.
pub(super) fn level_shapes(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    biomes: &horizon_client::biome::Biomes,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
    gen_settings: Option<&horizon_core::nbt::Tag>,
) -> horizon_client::chunk::LevelShapes {
    let (shapes, overrides) = read_level_shapes(
        world_root,
        resources,
        biomes,
        enabled_features,
        additional,
        gen_settings,
        None,
    );
    install_level_shapes(&overrides, &shapes, resources);
    shapes
}

fn read_level_shapes(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    biomes: &horizon_client::biome::Biomes,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
    gen_settings: Option<&horizon_core::nbt::Tag>,
    selection: Option<&horizon_client::datapack::Selection>,
) -> (horizon_client::chunk::LevelShapes, WorldgenOverrides) {
    let saved;
    let selection = match selection {
        Some(selection) => Some(selection),
        None => {
            saved = horizon_client::save::data_pack_selection(world_root);
            saved.as_ref()
        }
    };
    let (mut overrides, _) = worldgen_overrides_with_selection(
        world_root,
        resources,
        biomes,
        enabled_features,
        selection,
        additional,
    );
    horizon_client::save::merge_saved_world_gen_dimensions_from(gen_settings, &mut overrides);
    (shapes_of(&overrides), overrides)
}

fn install_level_shapes(
    overrides: &WorldgenOverrides,
    shapes: &horizon_client::chunk::LevelShapes,
    resources: &std::path::Path,
) {
    set_level_types(overrides, shapes);
    set_level_sea_levels(
        overrides,
        horizon_world::worldgen::overrides::mod_dimensions(),
        resources,
    );
}

/// The worldgen entries of the world's enabled data packs, and what the
/// generator leaves out of them.
fn worldgen_overrides_of(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    biomes: &horizon_client::biome::Biomes,
    enabled_features: &[String],
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> (
    horizon_world::worldgen::overrides::WorldgenOverrides,
    Vec<String>,
) {
    let saved = horizon_client::save::data_pack_selection(world_root);
    worldgen_overrides_with_selection(
        world_root,
        resources,
        biomes,
        enabled_features,
        saved.as_ref(),
        additional,
    )
}

/// The sea levels of the levels whose stem the mods or the data packs give: a mod's own
/// (`DimensionSettings::sea_level`), else the `sea_level` of the noise settings their stem names,
/// the packs' over the game's. The game's spawning, weather and maps then use them. A level of a
/// generator that reads no noise settings has its built-in level's, and the three built-in levels
/// too unless the packs replace their stem or their noise settings.
pub(super) fn set_level_sea_levels(
    overrides: &horizon_world::worldgen::overrides::WorldgenOverrides,
    mods: &[horizon_world::worldgen::overrides::ModDimension],
    resources: &std::path::Path,
) {
    use horizon_world::worldgen::overrides::{DIMENSIONS, NOISE_SETTINGS, stem_sea_level};
    // The content mods' noise settings are in the root's bundle.
    let bundled = std::cell::OnceCell::new();
    let read = |id: &str| -> Option<serde_json::Value> {
        if let Some((_, json)) = overrides
            .entries(NOISE_SETTINGS)
            .find(|(entry, _)| *entry == id)
        {
            return serde_json::from_str(json).ok();
        }
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let file = resources.join(format!(
            "data/{namespace}/worldgen/noise_settings/{path}.json"
        ));
        if let Ok(bytes) = std::fs::read(file) {
            return serde_json::from_slice(&bytes).ok();
        }
        let bundled = bundled.get_or_init(|| {
            std::fs::read(resources.join("worldgen/settings.json"))
                .ok()
                .and_then(|b| {
                    serde_json::from_slice::<std::collections::BTreeMap<String, String>>(&b).ok()
                })
                .unwrap_or_default()
        });
        if overrides.hides(NOISE_SETTINGS, id) {
            return None;
        }
        serde_json::from_str(bundled.get(id)?).ok()
    };
    let mut levels: Vec<(horizon_core::LevelKey, i32)> = Vec::new();
    for (id, stem) in overrides.entries(DIMENSIONS) {
        let own = mods.iter().find(|d| d.id == id).and_then(|d| d.sea_level);
        // The noise settings are what the terrain is built with; `sea_level` of the mod is for
        // a generator that has none.
        let stem = serde_json::from_str::<serde_json::Value>(stem).ok();
        // A superflat generator builds at -63 (`FlatLevelSource.getSeaLevel`) whatever its level
        // is told; a mod's explicit sea level still wins for it.
        let flat = stem
            .as_ref()
            .is_some_and(|stem| stem["generator"]["type"].as_str() == Some("minecraft:flat"));
        let sea = stem
            .and_then(|stem| stem_sea_level(&stem, &read))
            .or(own)
            .or(flat.then_some(-63));
        if let (Some(sea), Ok(key)) = (sea, horizon_core::LevelKey::parse(id)) {
            levels.push((key, sea));
        }
    }
    // A built-in level the packs gave no stem: its default noise settings, which a pack may replace.
    for (id, settings) in [
        ("minecraft:overworld", "minecraft:overworld"),
        ("minecraft:the_nether", "minecraft:nether"),
        ("minecraft:the_end", "minecraft:end"),
    ] {
        let Ok(key) = horizon_core::LevelKey::parse(id) else {
            continue;
        };
        if levels.iter().any(|(level, _)| *level == key) {
            continue;
        }
        let replaced = overrides
            .entries(NOISE_SETTINGS)
            .any(|(entry, _)| entry == settings);
        let sea = replaced
            .then(|| read(settings))
            .flatten()
            .and_then(|json| i32::try_from(json["sea_level"].as_i64()?).ok());
        if let Some(sea) = sea {
            levels.push((key, sea));
        }
    }
    horizon_world::level::set_sea_levels(levels);
    horizon_world::level::set_external_client_session(false);
    horizon_world::level::set_tectonic_snow_start_offsets(Vec::new());
}

/// The levels' shapes the mods' and packs' worldgen entries give.
pub(super) fn shapes_of(
    overrides: &horizon_world::worldgen::overrides::WorldgenOverrides,
) -> horizon_client::chunk::LevelShapes {
    use horizon_client::chunk::{ExtraLevel, LevelShape, LevelShapes};
    let mut shapes = LevelShapes::VANILLA;
    for level in [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ] {
        let shape = overrides.level_height(level).and_then(|h| {
            LevelShape::new(
                h.min_y,
                h.height,
                h.logical_height,
                h.has_skylight,
                h.has_ceiling,
            )
            .ok()
        });
        match shape {
            Some(shape) => *shapes.get_mut(level) = shape,
            None => log::warn!(
                "Horizon: data pack worldgen: the dimension type of {level} is not one the \
                 game accepts; the level keeps the vanilla build height"
            ),
        }
    }
    let extra: Vec<_> = overrides
        .entries(horizon_world::worldgen::overrides::DIMENSIONS)
        .filter(|(level, _)| !Dim::is_vanilla(level))
        .filter_map(|(level, stem)| {
            let shape = overrides.level_height(level).and_then(|h| {
                LevelShape::new(
                    h.min_y,
                    h.height,
                    h.logical_height,
                    h.has_skylight,
                    h.has_ceiling,
                )
                .ok()
            });
            if shape.is_none() {
                log::warn!(
                    "Horizon: data pack worldgen: the dimension type of {level} is not one the \
                     game accepts; the level is left out"
                );
            }
            // A stem's `type` is a dimension type's id, or the type itself.
            let stem = serde_json::from_str::<serde_json::Value>(stem).ok()?;
            let dimension_type = stem["type"].as_str().unwrap_or(level);
            Some(ExtraLevel {
                id: level.to_owned().leak(),
                dimension_type: dimension_type.to_owned().leak(),
                shape: shape?,
            })
        })
        .collect();
    shapes.set_extra(&extra);
    shapes
}

/// Serialises tests that mutate `DimensionFacts`'s process-wide level table so a parallel
/// `set_levels` (from another test or `prepare_world`'s `set_level_types`) cannot wipe entries
/// another test is asserting on.
#[cfg(test)]
pub(in crate::game) fn dimension_facts_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The dimension types the mods and packs changed or added, for the levels `shapes` holds: what
/// `DimensionFacts::of_level` answers for them. A type the game refuses keeps the level's own.
fn set_level_types(
    overrides: &horizon_world::worldgen::overrides::WorldgenOverrides,
    shapes: &horizon_client::chunk::LevelShapes,
) {
    #[cfg(test)]
    let _facts_lock = dimension_facts_test_lock();
    use horizon_core::LevelKey;
    let levels: Vec<&str> = [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ]
    .into_iter()
    .chain(shapes.extra().iter().map(|level| level.id))
    .collect();
    let mut facts = Vec::new();
    for level in &levels {
        match overrides.level_facts(level) {
            Some(Ok(found)) => facts.extend(LevelKey::parse(level).ok().map(|key| (key, found))),
            Some(Err(why)) => {
                // A vanilla type without the pack's file is vanilla's.
                let vanilla = overrides.checked_level_type(level).ok().and_then(|ty| {
                    horizon_world::dimension_type::DimensionFacts::vanilla(ty.as_str()?).cloned()
                });
                facts.extend(LevelKey::parse(level).ok().zip(vanilla));
                log::warn!(
                    "Horizon: data pack worldgen: the dimension type of {level} sets a field the game                  refuses ({why}); the level keeps the type it would have without it"
                );
            }
            None => {}
        }
    }
    horizon_world::dimension_type::DimensionFacts::set_levels(facts);
    // The attributes and timelines (the sky, fog and cloud over the day) of every level whose
    // dimension type a mod or a pack changed, the built-in three included: a pack that permits
    // respawn anchors in the Overworld sets them in that type's attributes, and gameplay reads
    // this table through `Environment::for_level` like it reads the facts above.
    let attributes = levels
        .iter()
        .filter_map(|level| {
            let (_, json) = overrides.level_type_json(level)?;
            let named = json.get("attributes").is_some() || json.get("timelines").is_some();
            named.then(|| (level.to_string(), json))
        })
        .collect();
    horizon_client::environment::Environment::set_level_attributes(attributes);
}

fn builtin_generator_id(path: &str) -> horizon_core::identifier::Identifier {
    horizon_core::identifier::Identifier::from_parts("minecraft", path)
        .expect("built-in chunk generator identifier")
}

/// What generates a level whose stem names a generator a mod registered.
enum ModLevel {
    /// The generator's terrain alone.
    Terrain(horizon_client::modgen::ModTerrain),
    /// Its terrain and the vanilla stages it asks for.
    Staged(VanillaTerrain),
}

/// The first level has already decoded its settings before the world was published.
/// The others, including runtime levels, decode when opened.
pub(super) enum LevelSource<'a> {
    Initial(Option<LevelGenerator>),
    Additional(Option<&'a super::runtime_levels::Generate>),
}

fn initial_mod_generator(
    id: &str,
    overrides: &WorldgenOverrides,
    level: &Level,
    options: &Options,
    res: &Resources,
    pack: &PackResources,
    overworld: horizon_client::chunk::LevelShape,
) -> Result<Option<LevelGenerator>> {
    if horizon_world::worldgen::mod_generators::mod_chunk_generators().is_empty() {
        return Ok(None);
    }
    let settings = level.world_gen_settings.as_ref();
    // Only a usable flat or debug generator takes precedence in make_streaming.
    // The full flat pipeline requires the same layer blocks as FlatTerrain.
    if id == Dim::Overworld.id()
        && (options.test_terrain
            || settings.is_some_and(|s| {
                let registry = &pack.assets.registry;
                let biomes = res.biomes();
                horizon_client::flatgen::FlatTerrain::from_settings(s, registry, biomes, overworld)
                    .is_some()
                    || horizon_client::debugworld::DebugTerrain::from_settings(
                        s, registry, biomes, overworld,
                    )
                    .is_some()
            }))
    {
        return Ok(None);
    }
    Ok(mod_generator(id, overrides, None, settings).transpose()?)
}

/// Read the effective generator object, including any vanilla level replacement.
/// A runtime stem takes priority, then the world's packs and mods, then its saved preset.
fn mod_generator(
    level: &str,
    overrides: &WorldgenOverrides,
    runtime_stem: Option<&serde_json::Value>,
    gen_settings: Option<&horizon_core::nbt::Tag>,
) -> Option<std::result::Result<LevelGenerator, String>> {
    use horizon_world::worldgen::{
        mod_generators::{level_generator_replacements, mod_chunk_generators, with_generator_type},
        overrides::DIMENSIONS,
    };
    let mut stem = runtime_stem.cloned().or_else(|| {
        overrides
            .entries(DIMENSIONS)
            .find(|(id, _)| *id == level)
            .and_then(|(_, stem)| serde_json::from_str(stem).ok())
            .or_else(|| {
                gen_settings
                    .and_then(|s| s.get("dimensions")?.get(level))
                    .map(horizon_client::save::saved_stem_json)
            })
    })?;
    if let Some(replacement) = level_generator_replacements().get(level) {
        stem = with_generator_type(&stem, replacement)?;
    }
    LevelGenerator::for_stem(level, stem, mod_chunk_generators())
}

/// Build the pipeline from the selected instance, including its stages and chunk ownership.
fn mod_terrain(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    additional: &[Arc<horizon_client::datapack::DataPack>],
    enabled_features: &[String],
    terrain_resources: TerrainResources<'_>,
    biomes: &horizon_client::biome::Biomes,
    dim: Dim,
    shape: horizon_client::chunk::LevelShape,
    seed: i64,
    structures: bool,
    source: LevelSource<'_>,
    gen_settings: Option<&horizon_core::nbt::Tag>,
) -> Option<std::result::Result<(ModLevel, horizon_core::identifier::Identifier), String>> {
    use horizon_world::worldgen::{
        mod_biome_sources::mod_biome_sources, mod_generators::mod_chunk_generators,
    };
    let overrides = std::cell::LazyCell::new(|| {
        let (mut overrides, _) =
            worldgen_overrides_of(world_root, resources, biomes, enabled_features, additional);
        horizon_client::save::keep_saved_levels(gen_settings, &mut overrides);
        overrides
    });
    let selected = match source {
        LevelSource::Initial(selected) => selected?,
        LevelSource::Additional(runtime) => {
            if mod_chunk_generators().is_empty() {
                return None;
            }
            let stem = match runtime {
                Some(super::runtime_levels::Generate::Stem(stem)) => Some(stem),
                _ => None,
            };
            match mod_generator(dim.id(), &overrides, stem, gen_settings)? {
                Ok(selected) => selected,
                Err(error) => return Some(Err(error)),
            }
        }
    };
    if selected.needs_vanilla() {
        let staged = VanillaTerrain::for_mod(
            terrain_resources,
            &overrides,
            seed,
            dim.id(),
            &selected.stem,
            selected.generator,
            structures,
        );
        return Some(
            staged
                .map(|terrain| (ModLevel::Staged(terrain), selected.id))
                .map_err(|e| format!("{}: {e}", dim.id())),
        );
    }
    Some(
        horizon_client::modgen::ModTerrain::from_generator(
            dim.id(),
            selected,
            mod_biome_sources(),
            terrain_resources.registry,
            biomes.index.clone(),
            shape,
            seed,
        )
        .map(|terrain| {
            let id = terrain.generator_type().clone();
            (ModLevel::Terrain(terrain), id)
        }),
    )
}

/// Registers the flat default sea level (`FlatLevelSource.getSeaLevel`, -63) only when no
/// explicit sea level is already registered for `key`. A runtime level's entry is removed
/// when it is unpublished (`unpublish_runtime_level`), so a reopened id registers the
/// default instead of inheriting the previous generator's sea level.
pub(super) fn register_flat_sea_level_if_unset(key: horizon_core::LevelKey) {
    if horizon_world::level::registered_sea_level(key).is_none() {
        horizon_world::level::register_sea_level(key, -63);
    }
}

/// The file beside the world that keeps the structure references of the level `id`. An id with a
/// `/` puts it in a folder of `data/`.
pub(super) fn structure_references_file(
    world_root: &std::path::Path,
    id: &str,
) -> std::path::PathBuf {
    world_root.join("data").join(format!(
        "horizon_structure_references_{}.json",
        id.replace(':', "_")
    ))
}

/// Where `inner` keeps the structure references an explorer map skips, and how it reads a
/// saved chunk's.
fn keep_structure_references(
    inner: &VanillaTerrain,
    world_root: &std::path::Path,
    dim: Dim,
    save: &Arc<SaveDir>,
) {
    inner.set_reference_file(structure_references_file(world_root, dim.id()));
    let save = save.clone();
    inner.set_saved_references(Arc::new(move |name, x, z| {
        save.start_references(x, z, name)
    }));
}

/// Build the component-aware [`horizon_client::save::SaveTables`] shared by world opening and
/// offline world conversion.
pub(super) fn build_save_tables(
    assets: &Assets,
    resources: &std::path::Path,
    item_data: &ItemData,
    keep_export: bool,
) -> Option<horizon_client::save::SaveTables> {
    let registry = super::chat::command_export(resources, keep_export)?;
    let pack_items = item_data.defaults().entries().keys().cloned();
    Some(
        horizon_client::save::SaveTables::new(assets).with_component_registry(registry, pack_items),
    )
}

pub(super) fn make_streaming(
    res: &Resources,
    pack: &PackResources,
    options: &Options,
    settings: &Settings,
    world_root: &std::path::Path,
    dim: Dim,
    shape: horizon_client::chunk::LevelShape,
    seeds: horizon_world::worldgen::decoration::DecorationSeeds,
    structure_salt: i64,
    enabled_features: &[String],
    biomes: Arc<Biomes>,
    source: LevelSource<'_>,
    same_world: Option<&SaveDir>,
    // The level's chunk alias, asked of the hook once per level open and given to the world too.
    alias: &horizon_core::chunk_alias::LevelAlias,
    gen_settings: Option<&horizon_core::nbt::Tag>,
    startup_mod_tickets: Option<&[horizon_core::nbt::Tag]>,
) -> Result<(
    Streaming,
    Arc<SaveDir>,
    Option<Arc<VanillaTerrain>>,
    horizon_core::identifier::Identifier,
)> {
    let runtime = match &source {
        LevelSource::Initial(_) => None,
        LevelSource::Additional(runtime) => *runtime,
    };
    let (seed, feature_seed_salt) = (seeds.world_seed, seeds.feature_seed_salt);
    let mut save = SaveDir::for_world(world_root, dim.id(), shape)?;
    save.enable_trusted_fluid_load();
    if let Some(tables) = same_world.and_then(|open| open.tables.get()) {
        let _ = save.tables.set(Arc::clone(tables));
    } else if let Some(tables) = build_save_tables(
        &pack.assets,
        &options.resources,
        &res.core.item_data,
        options.dedicated.is_none(),
    ) {
        let _ = save.tables.set(Arc::new(tables));
    }
    // One section palette budget per world, not one per level.
    if let Some(open) = same_world {
        save.share_section_palettes(open);
        save.set_provenance(open.provenance_on());
    }
    let save = Arc::new(save);
    let configure_seeds = |inner: &VanillaTerrain| -> Result<()> {
        if feature_seed_salt != 0 {
            inner.set_feature_seed_salt(feature_seed_salt);
        }
        if structure_salt != 0 {
            inner.set_spread_seed(save.structure_seed_selector(
                world_root,
                dim.id(),
                structure_salt,
            )?);
        }
        Ok(())
    };
    if dim == Dim::End {
        // Migrate before any chunk reader can cache the old block entities. A side file it
        // can't read stays where it is and costs only its old exits: the End still opens.
        if let Err(e) = save.migrate_end_gateway_exits() {
            log::warn!("Horizon: End gateway exits not migrated: {e}");
        }
    }
    let worldgen_dir = options.resources.join("worldgen");
    let terrain_resources = TerrainResources {
        data: Some(&pack.data_changes),
        dir: &worldgen_dir,
        registry: &pack.assets.registry,
        biomes: &biomes,
        item_data: &res.core.item_data,
    };
    let owned_gen_settings = if gen_settings.is_none() {
        horizon_client::save::world_gen_settings(world_root)
    } else {
        None
    };
    let gen_settings = gen_settings.or(owned_gen_settings.as_ref());
    let mut locator = None;
    let flat = (dim == Dim::Overworld)
        .then_some(gen_settings)
        .flatten()
        .and_then(|s| {
            horizon_client::flatgen::FlatTerrain::from_settings(
                s,
                &pack.assets.registry,
                res.biomes(),
                shape,
            )
        });
    // `DebugLevelSource`: the overworld of the Debug preset.
    let debug = (dim == Dim::Overworld)
        .then_some(gen_settings)
        .flatten()
        .and_then(|s| {
            horizon_client::debugworld::DebugTerrain::from_settings(
                s,
                &pack.assets.registry,
                res.biomes(),
                shape,
            )
        });
    // PlaceCommand.placeJigsaw/placeStructure generate directly, independently
    // of WorldOptions.generateStructures. Keep their flat locator available
    // even when automatic structure starts are disabled.
    let automatic_structures = gen_settings
        .map(horizon_client::save::WorldGen::from_settings)
        .is_none_or(|w| w.structures);
    let flat_settings = (dim == Dim::Overworld)
        .then_some(gen_settings)
        .flatten()
        .and_then(horizon_client::flatgen::FlatTerrain::pipeline_settings);
    // `adjustGenerationSettings`: a superflat world with features or lakes is decorated
    // whether or not its structures generate.
    let flat_decorates = flat_settings
        .as_ref()
        .is_some_and(|s| s.features || s.lakes);
    // A generator that cannot be built (a layer block the registry lacks, a level shorter
    // than the noise) leaves the world on its flat ground, as it was before.
    let flat_overrides = if flat.is_some() || flat_settings.is_some() || debug.is_some() {
        let overrides = world_worldgen_overrides(
            world_root,
            &options.resources,
            &biomes,
            enabled_features,
            &pack.additional_data,
        );
        // The generator checks this for the other levels; the flat ground and the Debug
        // world's grid build without one.
        let mut resolved = overrides.clone();
        horizon_client::save::merge_saved_world_gen_dimensions_from(gen_settings, &mut resolved);
        let level_type = resolved
            .checked_level_type(dim.id())
            .map_err(|e| OpenFailure::DataPacks(e.to_string()))?;
        Some((overrides, level_type))
    } else {
        None
    };
    let register_snow_start_offset = |terrain: Option<&VanillaTerrain>| {
        if let Ok(key) = horizon_core::LevelKey::parse(dim.id()) {
            let offset =
                terrain.and_then(|t| t.generator_data().tectonic_settings().snow_start_offset);
            horizon_world::level::register_tectonic_snow_start_offset(key, offset);
        }
    };
    let flat_vanilla = if let (Some(settings), Some((overrides, level_type))) =
        (flat_settings, &flat_overrides)
    {
        match VanillaTerrain::for_flat(
            terrain_resources,
            overrides,
            seed,
            &settings,
            automatic_structures,
            level_type,
        ) {
            Ok(mut terrain) => {
                terrain.add_mod_signs(res.facts());
                register_snow_start_offset(Some(&terrain));
                Some(Arc::new(terrain))
            }
            Err(e) if automatic_structures && settings.structure_candidates.is_some() => {
                return Err(e);
            }
            Err(e) => {
                log::warn!("Horizon: the superflat structures and features are unavailable: {e}");
                None
            }
        }
    } else {
        None
    };
    // The sea level the level's rules and the mods read is the one its generator builds with
    // (`ChunkGenerator.getSeaLevel`), so a pack's noise settings or a superflat world are seen:
    // the superflat generators' default is -63 (`FlatLevelSource.getSeaLevel`), registered only
    // when no explicit sea level (such as a mod's `ModDimension::sea_level`) is already set.
    let register_sea_level = |sea_level: i32| {
        if let Ok(key) = horizon_core::LevelKey::parse(dim.id()) {
            horizon_world::level::register_sea_level(key, sea_level);
        }
    };
    let register_flat_sea_level = || {
        if let Ok(key) = horizon_core::LevelKey::parse(dim.id()) {
            register_flat_sea_level_if_unset(key);
        }
    };
    if flat.is_some() || flat_vanilla.is_some() {
        register_flat_sea_level();
    }
    let (mut streaming, generator_type) = if let Some(generate) =
        runtime.filter(|generate| !matches!(generate, super::runtime_levels::Generate::Stem(_)))
    {
        // A level a mod opened with the default layers or with air alone.
        let flat = matches!(generate, super::runtime_levels::Generate::Flat);
        let inner = horizon_client::flatgen::FlatTerrain::of_layers(
            &pack.assets.registry,
            res.biomes(),
            shape,
            flat,
        )
        .ok_or("a runtime level's layers use a block the game lacks")?;
        register_flat_sea_level();
        register_snow_start_offset(None);
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner: Arc::new(inner),
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            builtin_generator_id("flat"),
        )
    } else if let Some(inner) = debug {
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner: Arc::new(inner),
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            builtin_generator_id("debug"),
        )
    } else if let Some(inner) = flat_vanilla
        .as_ref()
        .filter(|_| automatic_structures || flat_decorates)
        .cloned()
    {
        configure_seeds(&inner)?;
        if automatic_structures {
            inner.search_rings_behind();
        }
        inner.set_alias(alias.clone());
        keep_structure_references(&inner, world_root, dim, &save);
        locator = Some(inner.clone());
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner,
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            builtin_generator_id("flat"),
        )
    } else if let Some(inner) = flat {
        // A superflat world that neither decorates nor generates structures: its
        // layers alone. Only manual commands use the locator.
        locator = flat_vanilla;
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner: Arc::new(inner),
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            builtin_generator_id("flat"),
        )
    } else if options.test_terrain && dim == Dim::Overworld {
        let inner = Arc::new(TestTerrain::new(&pack.assets.registry, res.biomes())?);
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner,
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            builtin_generator_id("noise"),
        )
    } else if let Some((level, generator_id)) = mod_terrain(
        world_root,
        &options.resources,
        &pack.additional_data,
        enabled_features,
        terrain_resources,
        &biomes,
        dim,
        shape,
        seed,
        automatic_structures,
        source,
        gen_settings,
    )
    .transpose()?
    {
        let streaming = match level {
            ModLevel::Terrain(inner) => {
                register_snow_start_offset(None);
                Streaming::new(
                    Arc::new(Persistent {
                        inner: Arc::new(inner),
                        save: save.clone(),
                        registry: pack.assets.clone(),
                        biomes: biomes.clone(),
                    }),
                    pack.context_with(biomes.clone()),
                    res.threads(),
                )
            }
            ModLevel::Staged(mut inner) => {
                configure_seeds(&inner)?;
                inner.add_mod_signs(res.facts());
                register_sea_level(inner.sea_level());
                register_snow_start_offset(Some(&inner));
                let inner = Arc::new(inner);
                inner.load_structure_mobs_behind();
                inner.set_alias(alias.clone());
                keep_structure_references(&inner, world_root, dim, &save);
                locator = Some(inner.clone());
                Streaming::new(
                    Arc::new(Persistent {
                        inner,
                        save: save.clone(),
                        registry: pack.assets.clone(),
                        biomes: biomes.clone(),
                    }),
                    pack.context_with(biomes.clone()),
                    res.threads(),
                )
            }
        };
        (streaming, generator_id)
    } else {
        if runtime.is_some() {
            return Err(format!("{}: no generator builds this runtime level", dim.id()).into());
        }
        // WorldOptions.generateStructures, from the world's settings.
        let structures = automatic_structures;
        let preset = horizon_client::save::WorldGen::preset_from_settings(gen_settings);
        let mut overrides = world_worldgen_overrides(
            world_root,
            &options.resources,
            &biomes,
            enabled_features,
            &pack.additional_data,
        );
        horizon_client::save::keep_saved_levels(gen_settings, &mut overrides);
        let saved_stem = gen_settings
            .and_then(|s| s.get("dimensions")?.get(dim.id()))
            .map(horizon_client::save::saved_stem_json);
        // Region declarations and saves use multi-noise preset keys:
        // MultiNoiseBiomeSourceParameterLists.NETHER is "minecraft:nether", not the level id.
        let region_key = match dim {
            Dim::Overworld => Some("minecraft:overworld"),
            Dim::Nether => Some("minecraft:nether"),
            Dim::End | Dim::Extra(_) => None,
        };
        let regions = if let Some(key) = region_key {
            horizon_client::save::biome_regions::layout(world_root, key)
                .map_err(|e| format!("Failed to read the world's biome regions: {e}"))?
        } else {
            None
        };
        // A mod's noise settings the save names: a failure may be that mod's.
        let mod_terrain = saved_stem
            .as_ref()
            .and_then(|stem| stem["generator"]["settings"].as_str())
            .and_then(horizon_world::worldgen::generator::added_namespace);
        let mut inner = VanillaTerrain::for_world_with_settings(terrain_resources, &overrides, seed, preset, dim.id(), structures, saved_stem.as_ref(), regions).map_err(|e| {
                // Preparing again can't bring back what a mod or a pack adds.
                let message = if e.downcast_ref::<horizon_world::worldgen::generator::GeneratorError>()
                    .is_some_and(|e| e.is_added_resource())
                {
                    e.to_string()
                } else if let Some(namespace) = mod_terrain {
                    format!("{e}\nThe world's terrain is \"{namespace}\"'s: horizon-mod-content-warnings.txt lists the files of that mod that were left out")
                } else if overrides.is_empty() {
                    format!("{e}\nPrepare the worldgen bundle with the launcher, or: horizon-prepare --prepare")
                } else {
                    format!("{e}\nThe world's data packs change its world generation: one of them may not be made for this version")
                };
                use horizon_world::worldgen::generator::GeneratorError;
                match e.downcast_ref::<GeneratorError>() {
                    Some(GeneratorError::Decode(_) | GeneratorError::Resource(_)
                        | GeneratorError::Missing(..) | GeneratorError::BuildRange(_))
                        if !overrides.is_empty() => OpenFailure::DataPacks(message),
                    _ => OpenFailure::Other(message),
                }
            })?;
        let generator_type = if inner.is_flat() {
            builtin_generator_id("flat")
        } else {
            builtin_generator_id("noise")
        };
        inner.add_mod_signs(res.facts());
        configure_seeds(&inner)?;
        register_sea_level(inner.sea_level());
        register_snow_start_offset(Some(&inner));
        let inner = Arc::new(inner);
        // The first mob a fresh chunk generates needs the mob data: read it now,
        // off the server's tick (#13857). The End's chunks generate none.
        if dim != Dim::End {
            inner.load_structure_mobs_behind();
        }
        if dim == Dim::Overworld && structures {
            inner.search_rings_behind();
        }
        // Chunks an older version saved: the new chunks around them blend in.
        if dim == Dim::Overworld {
            let old = Arc::new(horizon_client::old_world::SavedOldWorld::new(
                save.clone(),
                pack.assets.clone(),
                res.biomes().clone(),
                inner.generator_data().clone(),
            ));
            // Saves of this folder take the old chunks' calculated blending data when
            // they are requested; a weak link, as the old world holds the folder.
            let weak = Arc::downgrade(&old);
            save.set_blending_lookup(Box::new(move |x, z| {
                weak.upgrade().and_then(|old| old.calculated(x, z))
            }));
            inner.set_old_world(old);
        }
        inner.set_alias(alias.clone());
        keep_structure_references(&inner, world_root, dim, &save);
        locator = Some(inner.clone());
        (
            Streaming::new(
                Arc::new(Persistent {
                    inner,
                    save: save.clone(),
                    registry: pack.assets.clone(),
                    biomes: biomes.clone(),
                }),
                pack.context_with(biomes.clone()),
                res.threads(),
            ),
            generator_type,
        )
    };
    // The forced chunks below are kept by stored chunk.
    streaming.set_alias(alias.clone());
    let slot_of = |id: &str| mod_api::TicketController::from_id(id).map(|c| c.slot());
    streaming.load_forced(
        save.load_forced_chunks(),
        match startup_mod_tickets {
            Some(records) => save.adopt_mod_tickets(records, slot_of),
            None => save.load_mod_tickets(slot_of),
        },
    );
    if save.carries_mod_tickets().is_none() {
        streaming.track_released_mod_tickets();
    }
    streaming.radius = if options.execution_role.is_dedicated_server() {
        -1
    } else {
        settings.render_distance
    };
    streaming.biome_blend = settings.biome_blend;
    streaming.smooth_lighting = settings.smooth_lighting;
    streaming.cutout_leaves = settings.cutout_leaves;
    streaming.better_grass_mode = settings.better_grass_mode();
    streaming.opaque_ice = settings.horizon.opaque_ice;
    streaming.distant_detail.from = settings.horizon.simple_distant_chunks;
    streaming.distant_light.from = settings.horizon.simple_distant_lighting;
    horizon_client_render::mesher::set_distant_merging(
        settings.horizon.simple_distant_chunks > 0 || settings.horizon.simple_distant_lighting > 0,
    );
    horizon_client_render::mesher::set_greedy_meshing(
        settings
            .horizon
            .greedy_meshing_effective(settings.smooth_lighting, settings.biome_blend),
    );
    streaming.leaf_culling = settings
        .horizon
        .leaf_culling_effective(pack.packs_override_leaves);
    streaming.biome_zoom = BiomeZoom::new(obfuscate_seed(seed));
    (streaming.sky_light, streaming.nether_shading) = level_light(dim.id(), shape);
    // A server draws nothing: neither the integrated server nor the
    // dedicated one meshes sections.
    streaming.mesh = options.execution_role.is_client();
    Ok((streaming, save, locator, generator_type))
}

/// Level `level`'s (sky light, Nether shading), from its own dimension type, a data pack's
/// included: `ChunkMap.<init>` gives the level a sky light engine when `DimensionType.hasSkyLight`
/// (which `shape` holds, as the chunk encoder and the save read it), and
/// `ClientLevel.cardinalLighting` shades by `DimensionType.cardinalLightType`.
fn level_light(level: &str, shape: horizon_client::chunk::LevelShape) -> (bool, bool) {
    use horizon_world::dimension_type::{CardinalLight, DimensionFacts};
    let key = horizon_core::LevelKey::parse(level).unwrap_or(horizon_core::LevelKey::OVERWORLD);
    let facts = DimensionFacts::of_level(key);
    (
        shape.sky_light,
        facts.cardinal_light == CardinalLight::Nether,
    )
}

#[cfg(test)]
fn integrated_world_resources() -> (Loaded, Options, Settings) {
    let resources = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(resources.clone()),
        Vec::new(),
        None,
        &resources,
        &settings,
        Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = resources;
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    (loaded, options, settings)
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;

    /// A level takes its sky light and shading from its own type, not from the built-in level of
    /// the same name or the Overworld's (#22376).
    #[test]
    fn levels_take_sky_light_and_shading_from_their_own_type() {
        use horizon_client::chunk::LevelShape;
        use horizon_core::LevelKey;
        use horizon_world::dimension_type::{CardinalLight, DimensionFacts};
        struct Forget(LevelKey);
        impl Drop for Forget {
            fn drop(&mut self) {
                DimensionFacts::remove_level(self.0);
            }
        }
        let skyless = LevelShape {
            sky_light: false,
            ..LevelShape::OVERWORLD
        };
        // A data pack level whose type has no sky and the Nether's cardinal light.
        let _facts_lock = dimension_facts_test_lock();
        let key = LevelKey::parse("test:sky_light_pocket").unwrap();
        let _forget = Forget(key);
        let mut own = DimensionFacts::overworld().clone();
        own.id = "test:sky_light_pocket".into();
        own.height.has_skylight = false;
        own.cardinal_light = CardinalLight::Nether;
        DimensionFacts::add_level(key, Box::leak(Box::new(own)));
        assert_eq!(level_light("test:sky_light_pocket", skyless), (false, true));
        // A pack's Overworld type without sky light: the default cardinal light stays.
        assert_eq!(level_light("minecraft:overworld", skyless), (false, false));
        // A pack giving the Nether sky light keeps the Nether's shading.
        assert_eq!(
            level_light("minecraft:the_nether", LevelShape::OVERWORLD),
            (true, true)
        );
    }

    /// A world whose level.dat does not read but whose level.dat_old does: only the
    /// dedicated server restores it unasked. Every role here carries the launch configuration
    /// (`options.dedicated`) a dedicated server and the integrated server thread both have, so
    /// it cannot be what decides.
    #[test]
    fn only_the_dedicated_role_takes_level_dat_old_unasked() {
        use execution_role::ExecutionRole::{Client, DedicatedServer, IntegratedServer};
        for (role, restored) in [
            (DedicatedServer, true),
            (IntegratedServer, false),
            (Client, false),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-level-dat-old-{role:?}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Level {
                name: "Recovered".into(),
                ..Level::default()
            }
            .write(&dir)
            .unwrap();
            std::fs::copy(dir.join("level.dat"), dir.join("level.dat_old")).unwrap();
            std::fs::write(dir.join("level.dat"), b"not a level").unwrap();
            let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
            options.dedicated = Some(Vec::new());
            options.execution_role = role;

            fall_back_to_level_dat_old_without_asking(options.execution_role, &dir, "world");

            assert_eq!(
                horizon_client::save::level_dat_issue(&dir, false).is_none(),
                restored,
                "{role:?}"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Closing a world back to the title makes the preload idle again, so the
    /// title behaves as a fresh one and the world screens may start a new
    /// preload (#19332). A preload still reading (no world opened) is left
    /// alone, and an already-idle preload stays idle.
    #[test]
    fn closing_a_world_makes_the_preload_idle_again() {
        // Its own state, not the process's PRELOAD: other tests open worlds and set that one.
        let mut preload = Preload::Used;
        release_preload(&mut preload);
        assert!(
            matches!(preload, Preload::Idle),
            "a released world's preload is idle again"
        );
        release_preload(&mut preload);
        assert!(
            matches!(preload, Preload::Idle),
            "releasing an idle preload keeps it idle"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn creation_rule_selection_reaches_the_saved_world() {
        use horizon_client::gamerules::{GameRules, Rule, RuleRegistry, Value};
        let rule = Rule {
            name: "example:enabled".into(),
            category: "example:machines".into(),
            default: Value::Bool(true),
            min: 0,
            max: 0,
        };
        let registry =
            Arc::new(RuleRegistry::with_mod_rules(&["example:machines".into()], &[rule]).unwrap());
        let mut create = horizon_client::title::WorldOptions {
            rules: GameRules::with_registry(registry.clone(), &[]),
            ..Default::default()
        };
        assert!(create.rules.set("example:enabled", Value::Bool(false)));
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("creation-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        with_game(|game| {
            let request = WorldRequest {
                owner: None,
                save_root: dir.clone(),
                folder: "test".into(),
                name: Some("test".into()),
                seed: Some(1),
                creative: true,
                create: Some(create.clone()),
                initial_packs: None,
                rule_registry: registry.clone(),
                feature_seed_salt: 0,
                structure_seed_salt: 0,
                session_lock: None,
            };
            assert!(Arc::ptr_eq(
                request.create.as_ref().unwrap().rules.registry(),
                &request.rule_registry
            ));
            game.load_world(request).unwrap();
            assert_eq!(
                game.ui.rules.get("example:enabled"),
                Some(Value::Bool(false))
            );
            assert!(Arc::ptr_eq(&game.level.rule_registry, &registry));
            game.save_game_with(true).unwrap();
        });
        assert_eq!(
            GameRules::load_with_registry(&dir, &[], registry).get("example:enabled"),
            Some(Value::Bool(false))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The pack biome the saved-biome test enables: the fields the generator reads of every
    /// biome (climate, `carvers`; `features` is optional).
    const PACK_BIOME: &str =
        r#"{"temperature":0.8,"downfall":0.4,"has_precipitation":true,"effects":{},"carvers":[]}"#;

    #[test]
    fn the_saved_biome_tests_pack_biome_decodes() {
        let climate =
            horizon_world::worldgen::biome_temperature::BiomeTemperatureSettings::from_json(
                PACK_BIOME,
            )
            .unwrap();
        assert!(climate.has_precipitation);
        assert_eq!(climate.base_temperature, 0.8);
        assert_eq!(climate.downfall, 0.4);
        let value: serde_json::Value = serde_json::from_str(PACK_BIOME).unwrap();
        assert_eq!(value["carvers"], serde_json::json!([]));
    }

    #[test]
    #[ignore = "daily"]
    fn a_loaded_missing_biome_survives_a_game_save_with_an_enabled_biome_pack() {
        let root = std::env::temp_dir().join(format!(
            "saved-biome-pack-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pack = root.join("datapacks/biomes");
        let entries = pack.join("data/test/worldgen/biome");
        std::fs::create_dir_all(&entries).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"Biome fixture","min_format":[121,0],"max_format":[121,0]}}"#,
        )
        .unwrap();
        std::fs::write(entries.join("present.json"), PACK_BIOME).unwrap();
        Level {
            data_packs: Some((vec!["vanilla".into(), "file/biomes".into()], vec![])),
            ..Level::default()
        }
        .write(&root)
        .unwrap();
        with_game(|game| {
            let before = game.res.biomes().with_packs([]);
            let mut chunk = horizon_client::chunk::Chunk::empty(8, 8);
            chunk.set_biome_cell(1, 20, 2, before.saved_id("gone_mod:highland"));
            let save = SaveDir::new(root.clone(), horizon_client::chunk::LevelShape::OVERWORLD);
            save.save(&[Arc::new(chunk)], &game.pack.assets.registry, &before)
                .unwrap();
            drop(save);
            let mut request = WorldRequest::new(
                "test",
                Some("test"),
                Some(1),
                true,
                None,
                game.level.rule_registry.clone(),
            )
            .unwrap();
            request.save_root = root.clone();
            game.load_world(request).unwrap();
            assert!(world_biomes!(game).contains("test:present"));
            game.streaming
                .set_forced_loaded(&mut game.world, 8, 8, true);
            let chunk = &game.world.chunks[&(8, 8)];
            let id = chunk.biome(4, 16, 8);
            assert_eq!(world_biomes!(game).saved_name(id), "gone_mod:highland");
            game.world.mark_dirty((8, 8));
            game.save_level(true).unwrap();
            let reloaded = game
                .save
                .load(8, 8, &game.pack.assets.registry, world_biomes!(game))
                .unwrap();
            assert_eq!(
                world_biomes!(game).saved_name(reloaded.biome(4, 16, 8)),
                "gone_mod:highland"
            );
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The other process may be a vanilla server at work: the open is refused before the upgrade
    /// moves or rewrites any of its files.
    #[test]
    #[ignore = "daily"]
    fn an_older_world_open_elsewhere_is_refused_as_it_was() {
        use horizon_client::save::{SessionLock, write_dat};
        use horizon_core::nbt::Tag;
        let root =
            std::env::temp_dir().join(format!("horizon-open-elsewhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = Tag::compound([
            ("version", Tag::Int(19133)),
            ("DataVersion", Tag::Int(4790)),
        ]);
        write_dat(&root.join("level.dat"), Tag::compound([("Data", data)])).unwrap();
        std::fs::write(root.join("level.dat_old"), b"kept").unwrap();
        std::fs::create_dir_all(root.join("region")).unwrap();
        let _elsewhere = SessionLock::acquire(&root).unwrap();
        let level = std::fs::read(root.join("level.dat")).unwrap();
        with_game(|game| {
            let rules = game.level.rule_registry.clone();
            let mut request = WorldRequest::new("test", None, None, true, None, rules).unwrap();
            request.save_root = root.clone();
            let refused = game.load_world(request).unwrap_err().to_string();
            assert!(refused.contains("already open"), "{refused}");
        });
        assert_eq!(std::fs::read(root.join("level.dat")).unwrap(), level);
        for kept in ["level.dat_old", "region", "session.lock"] {
            assert!(root.join(kept).exists(), "{kept}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// NeoForge's `ModMismatchEvent`: a world saved with version 1 of a mod and
    /// opened with version 2 fires `mod_mismatch` once with both versions, a
    /// mod no longer loaded with no current version; the mod that marks its
    /// own mismatch resolved gets no warning while the missing one does. The
    /// save records the loaded list, so the reopened world fires nothing, as a
    /// world without the list doesn't.
    #[test]
    #[ignore = "daily"]
    fn a_world_saved_with_other_mod_versions_fires_mod_mismatch() {
        use super::super::native_entity_refs::tests::run_fresh_cases;
        // The warning is read back from the process's logger and its last 50 lines. In the shared
        // test process another test may own the global logger, or flood those lines: this runs
        // in a process of its own.
        if run_fresh_cases(
            "game::world_loading::tests::a_world_saved_with_other_mod_versions_fires_mod_mismatch",
            "HORIZON_MOD_MISMATCH_CHILD",
            &["alone"],
        ) {
            return;
        }
        use horizon_client::save::{
            Level,
            level_mods::{ModRecord, set_loaded},
        };
        use mod_api::{Hooks, HostSide, ModEntry, ModMismatch, ModMismatchEvent};
        use std::sync::{Arc, Mutex};

        struct Migrating(Arc<Mutex<Vec<Vec<ModMismatch>>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Migrating {
            fn mod_mismatch(&self, _: HostSide, event: &mut ModMismatchEvent<'_>) {
                self.0.lock().unwrap().push(event.mismatches.to_vec());
                event.resolved.push("mismatch_test".to_owned().into());
            }
        }
        struct Erasing;
        #[mod_api::__subscriptions]
        impl Hooks for Erasing {
            fn mod_mismatch(&self, _: HostSide, event: &mut ModMismatchEvent<'_>) {
                assert_eq!(event.resolved[0].resolver, "mismatch_test");
                event.resolved.clear();
            }
        }
        struct Observing;
        #[mod_api::__subscriptions]
        impl Hooks for Observing {
            fn mod_mismatch(&self, _: HostSide, event: &mut ModMismatchEvent<'_>) {
                assert_eq!(event.resolved[0].resolver, "mismatch_test");
            }
        }
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("mod-mismatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        horizon_client::logging::init(&dir, "main");
        let record = |id: &str, version: &str| ModRecord {
            id: id.into(),
            version: version.into(),
        };
        let mismatch = |mod_id: &str, saved: &str, current: Option<&str>| ModMismatch {
            mod_id: mod_id.into(),
            saved_version: saved.into(),
            current_version: current.map(str::to_owned),
        };
        let request = |root: &std::path::Path| {
            let mut request = WorldRequest::new(
                "test",
                Some("test"),
                Some(1),
                true,
                None,
                Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
            )
            .unwrap();
            request.save_root = root.to_owned();
            request
        };
        let warnings = || -> Vec<String> {
            horizon_client::logging::recent_lines()
                .into_iter()
                .filter(|line| line.contains("Horizon: mod "))
                .collect()
        };
        let heard = Arc::new(Mutex::new(Vec::new()));
        let level = || Level {
            name: "test".into(),
            ..Level::default()
        };
        // The loaded list is the whole process's: the test's goes away when it ends, even
        // when it fails, so the tests after it save no list.
        struct Restore(Option<Vec<ModRecord>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                set_loaded(self.0.take());
            }
        }
        // Before the loaded mods are known: a world without the list.
        let _restore = Restore(set_loaded(None));
        let plain = dir.join("plain");
        level().write(&plain).unwrap();
        assert_eq!(Level::read(&plain).unwrap().saved_mods, None);
        // Saved with version 1 of the mod, and with one since gone.
        let changed = dir.join("changed");
        set_loaded(Some(vec![
            record("mismatch_test", "1.0.0"),
            record("gone", "0.5.0"),
        ]));
        level().write(&changed).unwrap();
        set_loaded(Some(vec![record("mismatch_test", "2.0.0")]));
        mod_platform::testing::with_mods(
            vec![
                ModEntry::new("mismatch_test", Box::new(Migrating(heard.clone()))),
                ModEntry::new("erasing", Box::new(Erasing)),
                ModEntry::new("observing", Box::new(Observing)),
            ]
            .into(),
            || {
                with_game(|game| {
                    game.load_world(request(&changed)).unwrap();
                    let lines = warnings();
                    assert_eq!(
                        *heard.lock().unwrap(),
                        vec![vec![
                            mismatch("mismatch_test", "1.0.0", Some("2.0.0")),
                            mismatch("gone", "0.5.0", None),
                        ]]
                    );
                    assert!(
                        lines.iter().any(|line| line.contains(
                            "Horizon: mod gone was 0.5.0 when the world was saved, now missing"
                        )),
                        "{lines:?}"
                    );
                    assert!(
                        !lines.iter().any(|line| line.contains("mod mismatch_test")),
                        "{lines:?}"
                    );
                    game.save_game_with(true).unwrap();
                });
                assert_eq!(
                    Level::read(&changed).unwrap().saved_mods,
                    Some(vec![record("mismatch_test", "2.0.0")])
                );
                // An unchanged list still fires.
                with_game(|game| {
                    game.load_world(request(&changed)).unwrap();
                    assert_eq!(heard.lock().unwrap().len(), 2);
                });
                // A world without the list fires nothing and gets the list on its save.
                with_game(|game| {
                    game.load_world(request(&plain)).unwrap();
                    assert_eq!(heard.lock().unwrap().len(), 2);
                    game.save_game_with(true).unwrap();
                });
                assert_eq!(
                    Level::read(&plain).unwrap().saved_mods,
                    Some(vec![record("mismatch_test", "2.0.0")])
                );
            },
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_mods_level_opens_with_no_data_packs() {
        use horizon_client::chunk::{LevelShape, LevelShapes};
        use horizon_client::datapack::worldgen_overrides_over;
        let (none, _) = worldgen_overrides_over(&[], &[], |_| true);
        assert_eq!(shapes_of(&none), LevelShapes::VANILLA);

        let pocket = horizon_world::worldgen::overrides::ModDimension {
            id: "test:pocket".into(),
            stem: r#"{"type":"test:pocket","generator":{"type":"minecraft:noise"}}"#.into(),
            dimension_type:
                r#"{"min_y":-128,"height":448,"logical_height":320,"has_skylight":false,"has_ceiling":true}"#
                    .into(),
            sea_level: None,
        };
        let (overrides, _) = worldgen_overrides_over(&[pocket], &[], |_| true);
        let shapes = shapes_of(&overrides);
        assert!(shapes.has("test:pocket"));
        assert_eq!(
            shapes.get("test:pocket"),
            LevelShape::new(-128, 448, 320, false, true).unwrap()
        );
        assert_eq!(shapes.dimension_type("test:pocket"), "test:pocket");
        assert_eq!(shapes.overworld, LevelShape::OVERWORLD);
    }

    fn install_floor() -> horizon_core::identifier::Identifier {
        use horizon_world::worldgen::mod_generators::{
            ChunkAccess, ModChunkGenerator, ModChunkGenerators, install_mod_chunk_generators,
        };
        struct Floor;
        impl ModChunkGenerator for Floor {
            fn for_settings(
                &self,
                settings: &str,
            ) -> Option<std::result::Result<Arc<dyn ModChunkGenerator>, String>> {
                let settings: serde_json::Value = serde_json::from_str(settings).unwrap();
                (settings["offset"] == -1).then(|| Err("negative offset".into()))
            }
            fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
                let stone = chunk.state("stone");
                chunk.set_block([0, chunk.min_y(), 0], stone);
            }
        }
        static INSTALL: std::sync::Once = std::sync::Once::new();
        let id = horizon_core::identifier::Identifier::parse("test:floor").unwrap();
        INSTALL.call_once(|| {
            let floor: Arc<dyn ModChunkGenerator> = Arc::new(Floor);
            install_mod_chunk_generators(ModChunkGenerators::from([(id.clone(), floor)]))
                .map_err(|_| "installed twice")
                .unwrap();
        });
        id
    }

    #[test]
    #[ignore = "daily"]
    fn invalid_generator_settings_refuse_creation_and_reopen_before_writing_level_data() {
        use horizon_client::{lan::playerdata, save};
        install_floor();
        let (loaded, options, settings) = integrated_world_resources();
        let player = "Player46606";
        let offline = horizon_protocol::crypto::offline_uuid(player);
        let account = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
        for (existing, newer_account) in [(false, false), (true, false), (true, true)] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path();
            let old = playerdata::path(root, offline);
            let new = playerdata::path(root, account);
            let offset = if newer_account { 0 } else { -1 };
            let dimensions = serde_json::json!({
                "minecraft:overworld": {
                    "type": "minecraft:overworld", "generator": {"type": "test:floor", "offset": offset}
                },
                "minecraft:the_nether": {
                    "type": "minecraft:the_nether", "generator": {"type": "test:floor", "offset": -1}
                }
            });
            save::write_world_gen_settings_for_preset(
                root,
                42,
                Default::default(),
                None,
                None,
                Some(save::json_tag(&dimensions)),
                Some("test:low"),
            )
            .unwrap();
            if existing {
                Level {
                    seed: 42,
                    player_uuid: Some(playerdata::uuid_ints(offline)),
                    dimension: "minecraft:overworld".into(),
                    world_gen_settings: save::world_gen_settings(root),
                    ..Default::default()
                }
                .write(root)
                .unwrap();
                assert!(old.is_file());
            }
            if newer_account {
                Level {
                    player_uuid: Some(playerdata::uuid_ints(account)),
                    dimension: "minecraft:the_nether".into(),
                    ..Default::default()
                }
                .write_player(root)
                .unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&old)
                    .unwrap()
                    .set_modified(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap();
            }
            let metadata = || {
                [root.join("level.dat"), old.clone(), new.clone()]
                    .map(|path| std::fs::read(path).ok())
            };
            let before = metadata();
            let saved = save::read_saved_preset(root).unwrap();
            let mut request = WorldRequest::new(
                "low",
                None,
                None,
                false,
                None,
                Level::default().rule_registry,
            )
            .unwrap()
            .owned_by(player, account);
            request.save_root = root.to_owned();
            let error = request
                .prepare(
                    &loaded.resources,
                    &loaded.pack,
                    &options,
                    &settings,
                    &horizon_world::datafix::progress::UpgradeProgress::new(),
                )
                .err()
                .expect("bad settings accepted")
                .to_string();
            assert!(error.contains("negative offset"), "{error}");
            let level = if newer_account {
                "minecraft:the_nether"
            } else {
                "minecraft:overworld"
            };
            assert!(error.contains(level), "{error}");
            assert_eq!(metadata(), before);
            assert!(!old.with_extension("dat_offline").exists());
            assert!(!new.with_extension("dat_old").exists());
            assert_eq!(save::read_saved_preset(root).unwrap(), saved);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn an_unavailable_flat_layer_allows_the_overworld_replacement() {
        use horizon_client::save;
        use horizon_world::worldgen::mod_generators::install_level_generator_replacements;
        let floor = install_floor();
        install_level_generator_replacements([("minecraft:overworld".into(), floor)].into())
            .unwrap();
        let (loaded, options, settings) = integrated_world_resources();
        for (block, offset, expected) in [
            ("minecraft:stone", -1, "minecraft:flat"),
            ("removed:stone", 1, "test:floor"),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let dimensions = serde_json::json!({"minecraft:overworld": {
                "type": "minecraft:overworld",
                "generator": {"type": "minecraft:flat", "offset": offset, "settings": {
                    "layers": [{"block": block, "height": 1}], "structure_overrides": []
                }}
            }});
            save::write_world_gen_settings_with(
                scratch.path(),
                42,
                Default::default(),
                None,
                None,
                Some(save::json_tag(&dimensions)),
            )
            .unwrap();
            let mut request = WorldRequest::new(
                "flat",
                None,
                None,
                false,
                None,
                Level::default().rule_registry,
            )
            .unwrap();
            request.save_root = scratch.path().to_owned();
            let prepared = request
                .prepare(
                    &loaded.resources,
                    &loaded.pack,
                    &options,
                    &settings,
                    &horizon_world::datafix::progress::UpgradeProgress::new(),
                )
                .unwrap();
            assert_eq!(
                prepared.world.generator_type.as_ref().unwrap().to_string(),
                expected
            );
        }
    }

    /// A registered level's stem finds its generator through the world's
    /// worldgen entries; the Overworld's noise stays the game's. Ignored as it
    /// installs the process-wide tables.
    #[test]
    #[ignore = "daily"]
    fn a_stem_naming_a_mods_generator_opens_on_mod_terrain() {
        use horizon_client::streaming::ChunkGenerator as _;
        use horizon_world::worldgen::overrides::{ModDimension, install_mod_dimensions};
        install_mod_dimensions(vec![ModDimension {
            id: "test:pocket".into(),
            stem: r#"{"type":"test:pocket","generator":{"type":"test:floor"}}"#.into(),
            dimension_type: r#"{"min_y":-128,"height":448,"logical_height":448}"#.into(),
            sea_level: None,
        }])
        .unwrap();
        let floor_id = install_floor();

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let biomes = horizon_client::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        )
        .unwrap();
        let registry = &horizon_client::assets::Assets::load(&root)
            .unwrap()
            .registry;
        let world =
            std::env::temp_dir().join(format!("horizon-mod-terrain-{}", std::process::id()));
        std::fs::create_dir_all(&world).unwrap();
        let (overrides, _) = worldgen_overrides_of(&world, &root, &biomes, &[], &[]);
        let shapes = shapes_of(&overrides);
        use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
        let inputs = LoadInputs::new(Default::default(), root.join("settings"));
        let item_data = Arc::new(
            horizon_world::item_defaults::ItemData::load(
                &root,
                LoadContext::new(DataLoadOrigin::ServerDataLoad, Arc::new(inputs), []),
            )
            .unwrap(),
        );
        let worldgen = root.join("worldgen");
        let resources = TerrainResources {
            data: None,
            dir: &worldgen,
            registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let open = |dim: Dim| {
            let shape = shapes.get(dim.id());
            mod_terrain(
                &world,
                &root,
                &[],
                &[],
                resources,
                &biomes,
                dim,
                shape,
                0,
                true,
                LevelSource::Additional(None),
                None,
            )
        };
        let pocket = Dim::Extra(mod_api::__private::dimension_key("test:pocket"));
        let Some(Ok((ModLevel::Terrain(terrain), generator_id))) = open(pocket) else {
            panic!("the stem names a registered generator that asks for no stage");
        };
        assert_eq!(generator_id, floor_id);
        assert_eq!(terrain.generator_type(), &floor_id);
        let chunk = terrain.finish(terrain.proto(&mut (), 0, 0));
        assert_eq!(
            chunk.block(0, -128, 0),
            registry.default_state("minecraft:stone").unwrap()
        );
        assert!(open(Dim::Overworld).is_none());
        let _ = std::fs::remove_dir_all(world);
    }

    /// Noise, superflat, debug, and mod-replaced worlds record the generator that built each level
    /// on `World::generator_type` and expose it through `LevelRef::generator_type`.
    #[test]
    #[ignore = "daily"]
    fn level_generator_type_matches_built_terrain() {
        use super::super::native_entity_refs::tests::with_game_role;
        use execution_role::ExecutionRole::IntegratedServer;
        use horizon_client::save::WorldPreset;
        use horizon_client::title::WorldOptions;
        use mod_api::{Host, Identifier};

        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let cases = [
            (WorldPreset::Normal, "minecraft:noise"),
            (WorldPreset::Flat, "minecraft:flat"),
            (WorldPreset::Debug, "minecraft:debug"),
        ];
        for (preset, expected) in cases {
            let scratch = tempfile::tempdir().unwrap();
            let world = scratch.path().join("world");
            with_game_role(root.clone(), IntegratedServer, |game| {
                let create = WorldOptions {
                    world_type: preset,
                    ..WorldOptions::default()
                };
                let request = WorldRequest {
                    owner: None,
                    save_root: world.clone(),
                    folder: "world".into(),
                    name: Some("Generator type fixture".into()),
                    seed: Some(12345),
                    creative: true,
                    create: Some(create),
                    initial_packs: None,
                    rule_registry: Level::default().rule_registry,
                    feature_seed_salt: 0,
                    structure_seed_salt: 0,
                    session_lock: None,
                };
                game.load_world(request).unwrap();
                let overworld = game.level("minecraft:overworld").unwrap();
                let host: &dyn Host = game;
                assert_eq!(
                    overworld.generator_type(host),
                    Some(Identifier::parse(expected).unwrap()),
                    "preset {preset:?}"
                );
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn both_server_roles_record_regions_before_world_generation() {
        mod_platform::__private::initialize().unwrap();
        use super::super::native_entity_refs::tests::with_game_role;
        use execution_role::ExecutionRole::{DedicatedServer, IntegratedServer};
        use horizon_client::streaming::ChunkGenerator as _;

        // Use biomes absent from the corresponding vanilla presets so a bare
        // generator cannot satisfy the chunk assertions.
        const REGIONS: [(Dim, &str, &str, &str); 2] = [
            (
                Dim::Overworld,
                "minecraft:overworld",
                "forest",
                "minecraft:warped_forest",
            ),
            (
                Dim::Nether,
                "minecraft:nether",
                "ice",
                "minecraft:ice_spikes",
            ),
        ];
        const WEIGHT: u32 = mod_api::BiomeRegion::MAX_WEIGHT;

        struct Regions;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Regions {
            fn register(
                &self,
                registrar: &mut dyn mod_api::Registrar,
                _: &mod_api::RegistrationContext,
            ) {
                for (_, preset, id, biome) in REGIONS {
                    registrar
                        .declare_biome_region(
                            id,
                            mod_api::BiomeRegion::new(
                                preset.into(),
                                WEIGHT,
                                vec![mod_api::BiomePoint {
                                    biome: biome.into(),
                                    temperature: (-2., 2.),
                                    humidity: (-2., 2.),
                                    continentalness: (-2., 2.),
                                    erosion: (-2., 2.),
                                    depth: (-2., 2.),
                                    weirdness: (-2., 2.),
                                    offset: 0.,
                                }],
                            ),
                        )
                        .unwrap();
                }
            }
        }
        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        for role in [IntegratedServer, DedicatedServer] {
            let scratch = tempfile::tempdir().unwrap();
            let world = scratch.path().join("world");
            mod_api::testing::with_dispatch(
                vec![mod_api::ModEntry::new("region_fixture", Box::new(Regions))].into(),
                || {
                    with_game_role(root.clone(), role, |game| {
                        let request = WorldRequest {
                            owner: None,
                            save_root: world.clone(),
                            folder: "world".into(),
                            name: Some("Region fixture".into()),
                            seed: Some(12345),
                            creative: true,
                            create: None,
                            initial_packs: None,
                            rule_registry: Level::default().rule_registry,
                            feature_seed_salt: 0,
                            structure_seed_salt: 0,
                            session_lock: None,
                        };
                        game.load_world(request).unwrap();
                        for (dim, preset, id, biome) in REGIONS {
                            let layout =
                                horizon_client::save::biome_regions::layout(&world, preset)
                                    .unwrap()
                                    .unwrap();
                            assert_eq!(layout.regions.len(), 1, "{role:?} {dim:?}");
                            assert_eq!(layout.regions[0].id, format!("region_fixture:{id}"));
                            assert_eq!(layout.regions[0].weight, WEIGHT);
                            assert_eq!(layout.regions[0].points[0].biome, biome);

                            game.enter_level(dim).unwrap();
                            let terrain = game.end.locator().unwrap();
                            // Find a chunk origin owned by the region, then generate
                            // the column with the terrain installed by world loading.
                            let probes: [[i32; 3]; 16] =
                                std::array::from_fn(|i| [i as i32 * 128, 16, 0]);
                            let index = terrain
                                .noise_biomes(&probes)
                                .iter()
                                .position(|sample| sample.as_deref() == Some(biome))
                                .unwrap_or_else(|| {
                                    panic!("{role:?} {dim:?} never selects {biome}")
                                });
                            let [qx, qy, qz] = probes[index];
                            let chunk = terrain.finish(terrain.proto(
                                &mut terrain.worker(),
                                qx / 4,
                                qz / 4,
                            ));
                            let biomes = game.world_biomes.as_ref().unwrap();
                            assert_eq!(biomes.name(chunk.biome(0, qy * 4, 0)), biome);
                        }
                    });
                },
            );
        }
    }

    #[test]
    fn worker_panics_reach_the_client() {
        let loader = WorldLoader {
            handle: std::thread::spawn(|| panic!("broken world initialization")),
        };
        assert_eq!(
            loader.finish().err().unwrap().to_string(),
            "world initialization worker panicked"
        );
    }

    /// Create World unselected packs: `open_world` installs every pack of the
    /// Create World folder into the new world and deletes the folder before
    /// `prepare_world` runs, so the unselected ones must land in the new
    /// level.dat's `DataPacks.Disabled` from the installed copies — not stay
    /// silently enabled.
    #[test]
    #[ignore = "daily"]
    fn create_world_unselected_packs_stay_disabled_in_level_dat() {
        let (loaded, options, settings) = integrated_world_resources();
        let scratch = tempfile::tempdir().unwrap();
        let save_root = scratch.path().join("world");
        // The Create World folder with a selected and an unselected pack, as
        // the Data Packs screen left it; `install` copies both into the new
        // world and the folder goes away, as `open_world` does.
        let pack_dir = scratch.path().join("mcworld-fixture");
        let format = horizon_core::version::DATA_PACK_FORMAT;
        for name in ["on", "off"] {
            let pack = pack_dir.join(name);
            std::fs::create_dir_all(&pack).unwrap();
            let meta = serde_json::json!({"pack": {
                "description": "fixture",
                "min_format": [format.0, format.1], "max_format": [format.0, format.1]
            }});
            std::fs::write(pack.join("pack.mcmeta"), meta.to_string()).unwrap();
        }
        horizon_client::datapack::install(&pack_dir, &save_root).unwrap();
        std::fs::remove_dir_all(&pack_dir).unwrap();
        let create = horizon_client::title::WorldOptions {
            data_packs: vec!["vanilla".into(), "file/on".into()],
            pack_dir: Some(pack_dir),
            ..Default::default()
        };
        let request = WorldRequest {
            save_root: save_root.clone(),
            folder: "world".into(),
            name: Some("Created".into()),
            seed: Some(7),
            creative: false,
            create: Some(create),
            initial_packs: None,
            owner: None,
            rule_registry: Level::default().rule_registry,
            feature_seed_salt: 0,
            structure_seed_salt: 0,
            session_lock: None,
        };
        let prepared = request
            .prepare(
                &loaded.resources,
                &loaded.pack,
                &options,
                &settings,
                &horizon_world::datafix::progress::UpgradeProgress::new(),
            )
            .unwrap();
        let (_, disabled) = prepared.level.data_packs.clone().unwrap();
        assert!(disabled.iter().any(|id| id == "file/off"), "{disabled:?}");
        let saved = horizon_client::save::data_pack_selection(&save_root).unwrap();
        assert!(
            saved.1.iter().any(|id| id == "file/off"),
            "level.dat keeps file/off disabled: {saved:?}"
        );
        assert!(
            horizon_client::datapack::enabled_ids(
                Some(&saved),
                &horizon_client::datapack::discover(&save_root),
                &prepared.level.enabled_features,
            )
            .iter()
            .all(|id| id != "file/off")
        );
    }
}

#[cfg(test)]
mod unused_feature_startup_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn actual_world_prepare_rejects_unused_invalid_feature() {
        let (loaded, options, settings) = integrated_world_resources();
        for (case, height) in [("valid", 0), ("invalid", -1)] {
            let root = std::env::current_dir().unwrap().join(case);
            let pack = root.join("datapacks/h259");
            std::fs::create_dir_all(pack.join("data/h259/worldgen/feature")).unwrap();
            std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"H259 unused feature","min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
            let json = format!(
                r#"{{"type":"minecraft:fill_layer","height":{height},"state":"minecraft:stone"}}"#
            );
            std::fs::write(
                pack.join("data/h259/worldgen/feature/unused_probe.json"),
                &json,
            )
            .unwrap();
            let mut level = Level {
                seed: 259,
                data_packs: Some((vec!["vanilla".into(), "file/h259".into()], vec![])),
                ..Level::default()
            };
            level.write(&root).unwrap();
            horizon_client::save::write_world_gen_settings(
                &root,
                259,
                horizon_client::save::WorldGen {
                    preset: horizon_client::save::WorldPreset::Flat,
                    structures: false,
                    bonus_chest: false,
                },
            )
            .unwrap();
            let (overrides, _) = worldgen_overrides_of(
                &root,
                &options.resources,
                loaded.resources.biomes(),
                &level.enabled_features,
                &loaded.pack.additional_data,
            );
            assert_eq!(
                overrides
                    .entries("features")
                    .find(|(id, _)| *id == "h259:unused_probe")
                    .unwrap()
                    .1,
                json
            );
            assert!(overrides.entries("placed_features").next().is_none());
            assert_eq!(
                horizon_client::save::WorldGen::read(&root).unwrap().preset,
                horizon_client::save::WorldPreset::Flat
            );
            let request = WorldRequest {
                save_root: root,
                folder: case.into(),
                name: None,
                seed: Some(259),
                creative: false,
                create: None,
                initial_packs: None,
                owner: None,
                rule_registry: Level::default().rule_registry,
                feature_seed_salt: 0,
                structure_seed_salt: 0,
                session_lock: None,
            };
            let result = request.prepare(
                &loaded.resources,
                &loaded.pack,
                &options,
                &settings,
                &horizon_world::datafix::progress::UpgradeProgress::new(),
            );
            if height == 0 {
                assert!(result.is_ok(), "valid unused registry entry must prepare");
                drop(result);
            } else {
                let error = match result {
                    Ok(_) => panic!(
                        "unused invalid h259:unused_probe was accepted by actual world preparation"
                    ),
                    Err(error) => error.to_string(),
                };
                assert!(error.contains("h259:unused_probe"), "{error}");
            }
        }
    }
}

#[cfg(test)]
mod unused_feature_preservation_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn startup_leaf_preservation_other_id_and_unrelated_feature() {
        let (loaded, options, settings) = integrated_world_resources();
        let root = std::env::current_dir().unwrap().join("preservation");
        let pack = root.join("datapacks/h259");
        let entries = pack.join("data/controls/worldgen/feature");
        std::fs::create_dir_all(&entries).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"H259 preservation controls","min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let leaf = r#"{"type":"minecraft:fill_layer","height":1,"state":"minecraft:stone"}"#;
        let unrelated = r#"{"type":"minecraft:no_op"}"#;
        std::fs::write(entries.join("another_id.json"), leaf).unwrap();
        std::fs::write(entries.join("unrelated.json"), unrelated).unwrap();
        let mut level = Level {
            seed: 259,
            data_packs: Some((vec!["vanilla".into(), "file/h259".into()], vec![])),
            ..Level::default()
        };
        level.write(&root).unwrap();
        horizon_client::save::write_world_gen_settings(
            &root,
            259,
            horizon_client::save::WorldGen {
                preset: horizon_client::save::WorldPreset::Flat,
                structures: false,
                bonus_chest: false,
            },
        )
        .unwrap();
        let (mut overrides, _) = worldgen_overrides_of(
            &root,
            &options.resources,
            loaded.resources.biomes(),
            &level.enabled_features,
            &loaded.pack.additional_data,
        );
        assert_eq!(
            overrides.entries("features").collect::<Vec<_>>(),
            vec![
                ("controls:another_id", leaf),
                ("controls:unrelated", unrelated),
            ]
        );
        // Labeled native preservation controls, not additional Java runtime coverage.
        overrides
            .validate_fill_layers(&loaded.pack.assets.registry)
            .unwrap();
        // The existing winning-entry map still owns precedence, not the validation phase.
        overrides.set(
            "features",
            "controls:another_id",
            r#"{"type":"minecraft:fill_layer","height":-1,"state":"minecraft:stone"}"#.into(),
        );
        let error = overrides
            .validate_fill_layers(&loaded.pack.assets.registry)
            .unwrap_err();
        assert!(error.to_string().contains("controls:another_id"));
        overrides.set("features", "controls:another_id", leaf.into());
        overrides
            .validate_fill_layers(&loaded.pack.assets.registry)
            .unwrap();
        let request = WorldRequest {
            save_root: root,
            folder: "preservation".into(),
            name: None,
            seed: Some(259),
            creative: false,
            create: None,
            initial_packs: None,
            owner: None,
            rule_registry: Level::default().rule_registry,
            feature_seed_salt: 0,
            structure_seed_salt: 0,
            session_lock: None,
        };
        assert!(
            request
                .prepare(
                    &loaded.resources,
                    &loaded.pack,
                    &options,
                    &settings,
                    &horizon_world::datafix::progress::UpgradeProgress::new(),
                )
                .is_ok(),
            "preservation: other-id leaf and unrelated no_op must still prepare"
        );
    }
}
