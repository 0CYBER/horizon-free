// Included in dedicated/mod.rs to preserve its existing module scope.

/// `server.toml`'s `[anticheat]`, beside server.properties when horizon-server runs the game; the
/// default (on) without the file or the section, off (with an error logged) when the section is wrong.
fn load_anticheat() -> horizon_anticheat::Config {
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return Default::default();
    };
    match horizon_anticheat::Config::from_server_toml(&text) {
        Ok(config) => {
            if config.enabled {
                log(
                    "INFO",
                    "Anticheat on (server.toml [anticheat]; enabled = false turns it off)",
                );
            }
            config
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; the anticheat stays off"),
            );
            horizon_anticheat::Config {
                enabled: false,
                ..Default::default()
            }
        }
    }
}

/// `server.toml`'s `[chat_filter]`, through the word list the executable installed
/// (`horizon_server_files::chat_guard`): none without one. Only `text_allowed` asks it.
fn load_chat_filter() -> Option<horizon_server_files::chat_guard::WordList> {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    let loaded = horizon_server_files::chat_guard::load_words(&text, std::path::Path::new("."));
    // Its "Chat filter on" line would say chat is filtered: only problems are told
    // (`chat_filter_warning` says what the list still does).
    for (level, line) in loaded.log.iter().filter(|(level, _)| *level != "INFO") {
        log(level, line);
    }
    loaded.guard
}

fn take_dedicated_worker_limit() -> Option<horizon_threads::server_core::WorkerQuota> {
    let quota = horizon_threads::server_core::take_worker_quota()?;
    log::info!(
        "Horizon: dedicated region workers are constrained to CPUs {:?}",
        quota.cpus()
    );
    Some(quota)
}

/// `server.toml`'s `[antidupe]`: none without the file or with anti-dupe off. Enabled but unable to
/// run (the section doesn't parse, the ledger doesn't open, no loader) stops the start: running on
/// without it would leave the server unguarded while its operator believes it guarded.
fn load_provenance(world_dir: &Path) -> Result<Option<Arc<dyn horizon_core::provenance::Sink>>> {
    load_provenance_from(Path::new("server.toml"), world_dir)
}

/// Starts reading what [`load_provenance`] will need beside the resource load. It reports
/// nothing: the load itself does, and stops the start where it did.
pub(in crate::game) fn preload_provenance(world_dir: &Path) {
    if let Ok(text) = std::fs::read_to_string("server.toml") {
        horizon_core::provenance::preload(&text, world_dir);
    }
}

/// [`load_provenance`] from `file`. Only a missing file means no anti-dupe: one that can't be read
/// (permissions, an I/O error, not UTF-8) may well enable it, so the start stops and says why.
fn load_provenance_from(
    file: &Path,
    world_dir: &Path,
) -> Result<Option<Arc<dyn horizon_core::provenance::Sink>>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Horizon antidupe: can't read {}: {e}. It may enable [antidupe], so the server \
                 won't start without knowing; fix the file's permissions or contents",
                file.display()
            )
            .into());
        }
    };
    let loaded = horizon_core::provenance::load(&text, world_dir);
    Ok(provenance_from(&text, loaded)?)
}

fn provenance_from(
    text: &str,
    loaded: horizon_core::provenance::Loaded,
) -> std::result::Result<Option<Arc<dyn horizon_core::provenance::Sink>>, String> {
    use horizon_core::provenance::Loaded;
    let refuse = |why: String| {
        Err(format!(
            "Horizon antidupe: {why}. server.toml enables [antidupe] but it can't run, so the \
             server won't start without it; fix the section, or set enabled = false to run \
             without anti-dupe"
        ))
    };
    match loaded {
        Loaded::Disabled => Ok(None),
        Loaded::Active(sink) => {
            log::info!(
                "Horizon antidupe: on ({}), observing item provenance",
                antidupe_summary(text)
            );
            Ok(Some(sink))
        }
        Loaded::MissingLoader => {
            let enabled = toml::from_str::<toml::Table>(text)
                .ok()
                .and_then(|table| table.get("antidupe")?.get("enabled")?.as_bool());
            if enabled == Some(true) {
                refuse("no loader is installed in this build".into())
            } else {
                Ok(None)
            }
        }
        Loaded::Error(err) => refuse(err),
        _ => Ok(None),
    }
}

/// `[antidupe]`'s mode and tracking, as the start reports them (the defaults where unset).
fn antidupe_summary(text: &str) -> String {
    let table = toml::from_str::<toml::Table>(text).ok();
    let section = table.as_ref().and_then(|table| table.get("antidupe"));
    let value = |key: &str, default: &str| {
        section
            .and_then(|section| section.get(key)?.as_str())
            .unwrap_or(default)
            .to_owned()
    };
    format!(
        "mode={}, track={}",
        value("mode", "alert"),
        value("track", "unstackable")
    )
}

/// A server without the chat_guard mod is told at each start that nothing filters its chat.
fn warn_removed_filter() {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    if let Some(warning) = chat_filter_warning(&text, running) {
        log("WARN", &warning);
    }
}

/// Whether the mod `id` is one the server runs: installed and switched on (a mod that did not start is
/// in the package list, not among the installed ones).
fn running(id: &str) -> bool {
    mod_api::__private::mod_index(id).is_some_and(mod_api::__private::mod_index_on)
}

/// What a server is told at each start about filtering, from its `server.toml` and the mods
/// `installed`: nothing once the chat_guard mod is, or once `[chat_filter] enabled = false` says no
/// filter is wanted.
fn chat_filter_warning(server_toml: &str, installed: impl Fn(&str) -> bool) -> Option<String> {
    let off = toml::from_str::<toml::Table>(server_toml).is_ok_and(|t| {
        t.get("chat_filter")
            .and_then(|section| section.get("enabled"))
            .and_then(toml::Value::as_bool)
            == Some(false)
    });
    if off || installed("chat_guard") {
        return None;
    }
    Some(
        "Chat, message commands, signs, books and anvil names are not filtered: Horizon's own filter \
         moved to the chat_guard server mod from horizon-mods; install it to filter them \
         (docs/mutes.md#filtering-chat). Horizon's word list ([chat_filter]) still answers mods \
         that ask text_allowed, and nothing else; `enabled = false` under [chat_filter] in \
         server.toml silences this and turns that list off too."
            .to_owned(),
    )
}

/// Mutes and `/tempban` are the `punishments` server mod's now. What a server says at each start while
/// it still has their data, which stays where it is for the mod to import: a mutes file that still holds
/// a mute that hasn't ended (a file it can't read or parse counts; only a missing one is no file),
/// whatever is installed, as the mod moves the file once its import has succeeded; and, without the
/// mod, every temporary ban still running, whoever its free-form source names.
fn removed_moderation_warning(
    mutes_file: &std::path::Path,
    bans: &BanList,
    now: i64,
    installed: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut found = Vec::new();
    let held = old_mutes(mutes_file, now);
    if let Some(held) = &held {
        found.push(format!(
            "chat-filter-mutes.json, with {held} (those players are not muted until the mod has imported it)"
        ));
    }
    if !installed("punishments") {
        let timed = bans
            .entries()
            .iter()
            .filter(|ban| ban.expires.is_some_and(|end| end > now))
            .count();
        if timed > 0 {
            found.push(format!(
                "{timed} temporary ban(s) in banned-players.json (they still hold and end on time)"
            ));
        }
    }
    // A running temporary ban may be another mod's (its source is free-form): only old mutes are
    // certainly the old commands' data.
    let advice = if installed("punishments") {
        "the punishments mod hasn't imported the mutes yet (it moves the file once it has; see its log)"
    } else if held.is_some() {
        "install the punishments server mod from horizon-mods, which imports the old data"
    } else {
        "if these came from the old /tempban, install the punishments server mod from horizon-mods, \
         which manages them"
    };
    (!found.is_empty()).then(|| {
        format!(
            "Mutes and /tempban are no longer built into Horizon: {advice} (docs/mutes.md). Left in place for it: {}",
            found.join("; ")
        )
    })
}

/// How many mutes that haven't ended at `now` the old mutes file holds, in words; None without the
/// file or with none left. A file it can't read is told with the error.
fn old_mutes(mutes_file: &std::path::Path, now: i64) -> Option<String> {
    let text = match std::fs::read_to_string(mutes_file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("mutes it can't read ({e})")),
    };
    let active = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|file| {
            let mutes = file.get("mutes")?.as_array()?;
            Some(
                mutes
                    .iter()
                    .filter(|mute| match mute.get("until") {
                        None | Some(serde_json::Value::Null) => true,
                        Some(until) => until.as_i64().is_none_or(|until| now < until),
                    })
                    .count(),
            )
        });
    match active {
        Some(0) => None,
        Some(count) => Some(format!("{count} mute(s) that haven't ended")),
        None => Some("mutes it can't read".to_owned()),
    }
}

/// `server.toml`'s `[combat]` (docs/pvp.md): `legacy = true` resolves melee hits by 1.8.9's rules. Off without
/// the file or the section, and (with an error logged) when the section is wrong.
fn load_combat() -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Combat {
        #[serde(default)]
        legacy: bool,
    }
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return false;
    };
    let section = toml::from_str::<toml::Table>(&text)
        .map_err(|e| e.to_string())
        .and_then(|mut t| match t.remove("combat") {
            Some(section) => section
                .try_into::<Combat>()
                .map(|c| c.legacy)
                .map_err(|e| format!("[combat]: {e}")),
            None => Ok(false),
        });
    match section {
        Ok(legacy) => {
            if legacy {
                log(
                    "INFO",
                    "1.8 combat rules on (server.toml [combat]; legacy = false turns them off)",
                );
            }
            legacy
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; fights keep vanilla rules"),
            );
            false
        }
    }
}

/// The `[exploits]` section of a `server.toml` (docs/server.md).
fn parse_exploits(
    text: &str,
) -> std::result::Result<horizon_server_files::exploits::Exploits, String> {
    use horizon_server_files::exploits::Exploits;
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    // A rolling /restart keeps the old supervisor alive. It rejects newer
    // [exploits] keys, but forwards scalar [properties] settings.
    let key = "disable_vanilla_chunk_loaders";
    let mut section = table
        .remove("exploits")
        .unwrap_or_else(|| toml::Value::Table(toml::Table::new()));
    if let Some(exploits) = section.as_table_mut()
        && !exploits.contains_key(key)
        && let Some(value @ toml::Value::Boolean(_)) =
            table.get("properties").and_then(|props| props.get(key))
    {
        exploits.insert(key.into(), value.clone());
    }
    section
        .try_into::<Exploits>()
        .map_err(|e| format!("[exploits]: {e}"))
}

/// `server.toml`'s `[exploits]` (docs/server.md): opt-in controls for chunk loading and item
/// duplication. All default to `false` (1:1 vanilla 26.3 parity) without the file or section, and
/// (with an error logged) when the section is invalid.
fn load_exploits() -> horizon_server_files::exploits::Exploits {
    use horizon_server_files::exploits::Exploits;
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return Exploits::default();
    };
    match parse_exploits(&text) {
        Ok(exploits) => {
            if !exploits.is_default() {
                log(
                    "INFO",
                    &format!(
                        "Exploit toggles active (server.toml [exploits]): disable_rail_duplication={}, disable_carpet_duplication={}, disable_gravity_block_duplication={}, disable_tnt_duplication={}, disable_vanilla_chunk_loaders={}",
                        exploits.disable_rail_duplication,
                        exploits.disable_carpet_duplication,
                        exploits.disable_gravity_block_duplication,
                        exploits.disable_tnt_duplication,
                        exploits.disable_vanilla_chunk_loaders,
                    ),
                );
            }
            exploits
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; using vanilla [exploits] defaults"),
            );
            Exploits::default()
        }
    }
}

/// The supervisor filters server.toml against local owner decisions for this exact
/// engine. Direct launches, stale exports and missing or malformed handoffs grant nothing.
fn load_mod_http() -> horizon_server_files::mod_http::ModHttp {
    use horizon_server_files::mod_http::ModHttp;
    if std::env::var("HORIZON_SUPERVISED").as_deref() != Ok("1") {
        return ModHttp::default();
    }
    let Ok(text) = std::env::var("HORIZON_APPROVED_MOD_HTTP") else {
        return ModHttp::default();
    };
    match serde_json::from_str::<ModHttp>(&text) {
        Ok(rules) if rules.check().is_ok() => rules,
        _ => {
            log(
                "ERROR",
                "Invalid server approval list. Mod HTTP is disabled.",
            );
            ModHttp::default()
        }
    }
}

/// Parsed `[entities]` settings that the dedicated server loads directly from `server.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
struct EntitySettings {
    villager_lobotomize: bool,
    villager_lobotomize_check_interval: u32,
    spawn_limits: horizon_server_files::mob_spawning::SpawnLimitsConfig,
    despawn_range_hard: Option<u32>,
    despawn_range_soft: Option<u32>,
}

impl Default for EntitySettings {
    fn default() -> Self {
        Self {
            villager_lobotomize: false,
            villager_lobotomize_check_interval:
                horizon_client::mobs::villager::lobotomy::DEFAULT_INTERVAL,
            spawn_limits: horizon_server_files::mob_spawning::SpawnLimitsConfig::default(),
            despawn_range_hard: None,
            despawn_range_soft: None,
        }
    }
}

/// `server.toml`'s `[entities]` (docs/server.md): `villager_lobotomize`, `[entities.spawn_limits]`,
/// and `despawn_range_hard` / `despawn_range_soft`. Vanilla defaults without the file or section,
/// and (with an error logged) when the section is invalid.
fn load_entities() {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    match parse_entities(&text) {
        Ok(settings) => {
            if settings.villager_lobotomize {
                log(
                    "INFO",
                    &format!(
                        "villagers that cannot move skip their brain, rechecked every {} ticks (server.toml [entities])",
                        settings.villager_lobotomize_check_interval
                    ),
                );
            }
            horizon_client::mobs::villager::lobotomy::configure(
                settings.villager_lobotomize,
                settings.villager_lobotomize_check_interval,
            );
            let limits =
                horizon_client::mobs::spawn_tuning::resolve_spawn_limits(&settings.spawn_limits);
            if !settings.spawn_limits.is_default() {
                log(
                    "INFO",
                    &format!(
                        "natural mob spawn limits: monster={}, creature={}, ambient={}, axolotls={}, underground_water_creature={}, water_creature={}, water_ambient={} (server.toml [entities.spawn_limits])",
                        limits.monster,
                        limits.creature,
                        limits.ambient,
                        limits.axolotls,
                        limits.underground_water_creature,
                        limits.water_creature,
                        limits.water_ambient,
                    ),
                );
            }
            horizon_client::mobs::spawn_tuning::configure_spawn_limits(limits);
            horizon_client::mobs::spawn_tuning::configure_despawn_ranges(
                settings.despawn_range_soft,
                settings.despawn_range_hard,
            );
            if settings.despawn_range_hard.is_some() || settings.despawn_range_soft.is_some() {
                log(
                    "INFO",
                    &format!(
                        "mob despawn ranges: soft={} blocks, hard={} blocks (water_ambient hard={} blocks) (server.toml [entities])",
                        horizon_client::mobs::spawn_tuning::despawn_soft_distance(false),
                        horizon_client::mobs::spawn_tuning::despawn_hard_distance(false),
                        horizon_client::mobs::spawn_tuning::despawn_hard_distance(true),
                    ),
                );
            }
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; using vanilla [entities] defaults"),
            );
            horizon_client::mobs::villager::lobotomy::configure(
                false,
                horizon_client::mobs::villager::lobotomy::DEFAULT_INTERVAL,
            );
            horizon_client::mobs::spawn_tuning::configure_spawn_limits(
                mod_api::SpawnLimits::VANILLA,
            );
            horizon_client::mobs::spawn_tuning::configure_despawn_ranges(None, None);
        }
    }
}

/// The `[entities]` section of a `server.toml`. The section's other keys (`dab`, `max_collisions`)
/// belong to environment-configured settings, so unknown top-level keys are skipped here;
/// `horizon-server` refuses typos when it reads the file, and `[entities.spawn_limits]` always
/// refuses unknown keys.
fn parse_entities(text: &str) -> std::result::Result<EntitySettings, String> {
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    let Some(section) = table.remove("entities") else {
        return Ok(EntitySettings::default());
    };
    let e: EntitySettings = section.try_into().map_err(|e| format!("[entities]: {e}"))?;
    if e.villager_lobotomize_check_interval == 0 {
        return Err("[entities]: villager_lobotomize_check_interval must be at least 1".into());
    }
    e.spawn_limits
        .check()
        .map_err(|err| format!("[entities]: {err}"))?;
    horizon_server_files::mob_spawning::check_despawn_ranges(
        e.despawn_range_soft,
        e.despawn_range_hard,
    )
    .map_err(|err| format!("[entities]: {err}"))?;
    Ok(e)
}

/// The secret for Velocity's player information forwarding, from `forwarding.secret` beside server.properties.
/// No file means no forwarding. A file that is empty or can't be read stops the start, because an empty secret
/// would let anyone sign a login, and a typo must not leave a server open that was meant to be behind a proxy.
fn forwarding_secret(online: bool) -> Result<Option<Vec<u8>>> {
    const FILE: &str = "forwarding.secret";
    if !std::path::Path::new(FILE).exists() {
        return Ok(None);
    }
    if online {
        log(
            "WARN",
            "forwarding.secret is ignored: the proxy authenticates the players, so set \"online-mode\" to \"false\".",
        );
        return Ok(None);
    }
    let text = std::fs::read(FILE).map_err(|e| format!("{FILE}: {e}"))?;
    let secret = text.trim_ascii().to_vec();
    if secret.is_empty() {
        return Err(format!(
            "{FILE} is empty: put the proxy's forwarding secret in it, or remove the file"
        )
        .into());
    }
    log(
        "INFO",
        "Velocity player information forwarding is on (forwarding.secret)",
    );
    Ok(Some(secret))
}

/// `MinecraftServer.runServer`'s overload warning for a server `behind` its
/// schedule, in milliseconds and in ticks of `tick`.
fn overload_warning(behind: Duration, tick: Duration) -> String {
    format!(
        "Can't keep up! Is the server overloaded? Running {}ms or {} ticks behind",
        behind.as_millis(),
        behind.as_nanos() / tick.as_nanos().max(1)
    )
}

/// `ServerGamePacketListenerImpl.tick`'s idle kick: a player whose last action is more than
/// `minutes` (`player-idle-timeout`, none when 0 or less) behind, counted here in ticks, is kicked,
/// unless the End poem is showing (`ServerPlayer.wonGame`): its client sends no action until it
/// asks to respawn.
fn idles_out(idle_ticks: u64, minutes: i32, won_game: bool) -> bool {
    let Ok(minutes @ 1..) = u64::try_from(minutes) else {
        return false;
    };
    !won_game && idle_ticks > minutes * 1200
}

/// Log4j's console pattern: `[HH:mm:ss] [thread/LEVEL]: message`.
pub(in crate::game) fn log(level: &str, message: &str) {
    log_from("Server thread", level, message);
}

/// The next line of the console without its line end; None once `from` ends. Bytes that aren't UTF-8
/// become `U+FFFD`, as Java's reader does, so they never end the console.
fn read_console_line(from: &mut impl std::io::BufRead) -> Option<String> {
    let mut line = Vec::new();
    from.read_until(b'\n', &mut line).ok().filter(|n| *n > 0)?;
    let line = String::from_utf8_lossy(&line);
    Some(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// A line from another of vanilla's threads (the login's User Authenticator).
fn log_from(thread: &str, level: &str, message: &str) {
    let file_level = match level {
        "WARN" => ::log::Level::Warn,
        "ERROR" => ::log::Level::Error,
        _ => ::log::Level::Info,
    };
    horizon_client::logging::write_as(thread, file_level, message);
    CAPTURE.with_borrow_mut(|lines| {
        if let Some(lines) = lines {
            lines.push(message.to_owned());
        }
    });
    // Log4j's %d{HH:mm:ss}: the local time, as in logs/latest.log.
    // The launcher can close its stdout pipe while the server keeps running.
    let _ = writeln!(
        std::io::stdout().lock(),
        "[{}] [{thread}/{level}]: {message}",
        chrono::Local::now().format("%H:%M:%S")
    );
}

thread_local! {
    /// The lines logged while a control request runs a console command.
    static CAPTURE: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` and returns the lines it logged.
pub(in crate::game) fn capture_log(f: impl FnOnce()) -> Vec<String> {
    // A capture inside another (a mod's console command during a control request) keeps its
    // own lines and leaves the outer one as it was.
    let outer = CAPTURE.replace(Some(Vec::new()));
    // A panic in `f` that a caller catches must not leave this capture installed.
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let lines = CAPTURE.replace(outer).unwrap_or_default();
    if let Err(payload) = ran {
        std::panic::resume_unwind(payload);
    }
    lines
}

/// What `--help` prints: `Main.main`'s options as joptsimple lists them, with Horizon's own.
fn help(allow_missing_mods: &str) -> String {
    format!(
        "Option                 Description
------                 -----------
--allowMissingMods     {allow_missing_mods}
--bonusChest
--demo
--eraseCache
--forceUpgrade
--game-tests           Enables test-only mod content (or HORIZON_GAME_TESTS=1/true)
--help
--initSettings         Initializes 'server.properties' and 'eula.txt', then quits
--jfrProfile
--nogui
--pidFile <Path>
--port <Integer>       (default: -1)
--recreateRegionFiles
--safeMode             Loads level with vanilla datapack only
--serverId <String>
--universe <String>    (default: .)
--world <String>"
    )
}

/// Main.main up to the server start: arguments, server.properties (stored
/// back at once), eula.txt. False when the process should stop here.
pub(super) fn preflight(options: &mut Options) -> Result<bool> {
    let args = options.dedicated.clone().unwrap_or_default();
    let mut universe = PathBuf::from(".");
    let mut world = None;
    let mut port = None;
    let mut init_settings = false;
    let mut allow_missing_mods = false;
    let mut safe_mode = false;
    let mut bonus_chest = false;
    let (mut force, mut erase_cache, mut recreate_region_files) = (false, false, false);
    for argument in crate::entry::dedicated_arguments::parse(&args) {
        let (name, value) = argument?;
        match name {
            "nogui" | "demo" | "jfrProfile" | "game-tests" => {}
            "forceUpgrade" => force = true,
            "eraseCache" => erase_cache = true,
            "recreateRegionFiles" => recreate_region_files = true,
            "initSettings" => init_settings = true,
            "safeMode" => safe_mode = true,
            "bonusChest" => bonus_chest = true,
            name if name == horizon_client::save::level_mods::ALLOW_FLAG => {
                allow_missing_mods = true
            }
            "help" => {
                let allow = missing_mods::in_english(|| {
                    horizon_client::lang::get("horizon.missing_mods.server.help")
                });
                eprintln!("{}", help(&allow));
                return Ok(false);
            }
            "universe" => universe = PathBuf::from(value.expect("parsed operand")),
            "world" => world = Some(value.expect("parsed operand").to_owned()),
            "port" => {
                let v: i32 = value.expect("parsed operand").parse()?;
                port = u16::try_from(v).ok();
            }
            "serverId" | "pidFile" => {
                let value = value.expect("parsed operand");
                if name == "pidFile" {
                    std::fs::write(value, std::process::id().to_string())?;
                }
            }
            _ => return Err(format!("{name} is not a recognized option").into()),
        }
    }
    let started = Instant::now();
    let settings = PathBuf::from("server.properties");
    let props = ServerProperties::from_file(&settings, &mut SystemEntropy::default())?;
    horizon_world::region::set_sync_chunk_writes(props.sync_chunk_writes);
    for w in &props.warnings {
        log("WARN", w);
    }
    // A dedicated server's tree: /op, /ban, /whitelist... (single player's
    // server thread is an integrated one and never gets here).
    horizon_client::command::vanilla::set_dedicated_commands(true);
    horizon_client::command::vanilla::set_supervised_commands(supervised());
    // Horizon's own commands are the owner's choice, off as on vanilla.
    if props
        .raw
        .get(horizon_client::command::vanilla::PREGEN_PROPERTY)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        horizon_client::command::vanilla::set_horizon_commands(true);
    }
    props.store(&settings)?;
    // `RegionFileVersion.configure`: the compression every region file this
    // server writes uses, from `region-file-compression`. An unknown name is
    // logged with the ones there are, and the default (deflate) stays.
    if !horizon_world::compression::Compression::configure(&props.region_file_compression) {
        log(
            "ERROR",
            &format!(
                "Invalid `region-file-compression` value `{}` in server.properties. Please use one of: {}",
                props.region_file_compression,
                horizon_world::compression::REGION_FILE_NAMES.join(",")
            ),
        );
    }
    let eula_file = PathBuf::from("eula.txt");
    let agreed = match eula::agreed(&eula_file) {
        Ok(a) => a,
        Err(w) => {
            log("WARN", &w);
            false
        }
    };
    if init_settings {
        let abs = |p: &PathBuf| std::env::current_dir().map_or(p.clone(), |d| d.join(p));
        log(
            "INFO",
            &format!(
                "Initialized '{}' and '{}'",
                abs(&settings).display(),
                abs(&eula_file).display()
            ),
        );
        return Ok(false);
    }
    if !agreed {
        log(
            "INFO",
            "You need to agree to the EULA in order to run the server. Go to eula.txt for more info.",
        );
        return Ok(false);
    }
    let level_name = world.unwrap_or_else(|| props.level_name.clone());
    let force_upgrade = ForceUpgrade::requested(force, erase_cache, recreate_region_files);
    horizon_threads::keep_pages_briefly();
    SETUP
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap()
        .replace(Setup {
            props,
            universe,
            level_name,
            port,
            started,
            allow_missing_mods,
            safe_mode,
            bonus_chest,
            kept_pages: force_upgrade
                .is_none()
                .then(horizon_threads::keep_free_pages),
            force_upgrade,
        });
    Ok(true)
}
