//! `server.toml`, the one file an owner edits (docs/server.md, section 4).
//!
//! It has typed sections for what owners change and `[properties]` for any other vanilla key. Before every
//! start the supervisor writes them into `server.properties`, which the game reads exactly as vanilla's
//! server does; what the game changes there itself (`/whitelist on`) is copied back afterwards.

use crate::launch::Launch;
use horizon_platform::java_properties::{Properties, date_string, now_millis};
use horizon_platform::server_files::biome_regions::BiomeRegions;
#[cfg(test)]
use horizon_platform::server_files::biome_regions::MissingRegions;
pub use horizon_platform::server_files::exploits::Exploits;
pub use horizon_platform::server_files::mob_spawning::{
    MAX_SPAWN_LIMIT, SpawnLimitsConfig, check_despawn_ranges,
};
use horizon_platform::server_files::mod_http::ModHttp;
use horizon_platform::server_files::properties::{
    DIFFICULTIES, GAME_MODES, ServerProperties, SystemEntropy, parse_permission_level,
};
use horizon_platform::server_files::virtual_operator::VirtualOperatorConfig;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

pub const FILE: &str = "server.toml";

/// The `backups.keep` values `config set` and `server.toml` both accept.
pub const BACKUPS_KEEP: std::ops::RangeInclusive<i64> = 1..=1000;
/// The `backups.replaced_keep` values `config set` and `server.toml` both accept (0 keeps all).
pub const BACKUPS_REPLACED_KEEP: std::ops::RangeInclusive<i64> = 0..=1000;
pub const PROPERTIES: &str = "server.properties";

/// What `init` writes: every typed setting, with vanilla 26.4's defaults and what it means.
pub const TEMPLATE: &str = r##"# Horizon server settings (docs/server.md). The server writes them into server.properties before
# every start: edit this file, not that one.

[server]
motd = "A Minecraft Server"  # the line under the server's name in the server list
port = 25565                 # the port players connect to
bind = ""                    # listen on every address, or only on this one (server-ip)
max_players = 20             # how many players can be online at once
online_mode = true           # check players' Minecraft accounts (false: anyone joins under any name)
whitelist = true             # only whitelisted players and operators can join
enforce_whitelist = false    # kick online players taken off the whitelist
view_distance = 10           # chunks sent around each player
simulation_distance = 10     # chunks around each player where mobs, crops and redstone tick
max_view_distance = 0        # past view_distance, saved chunks only, up to this (never generated; 0: off)
max_viewed_loaded_chunks = 2048             # chunks a mod may keep loaded for one player in another level (0: none; at most 4489, higher values lowered with a warning; an older Horizon client gets at most 2048)
max_viewed_ticking_chunks = 441             # of them, ticking (one player's simulation area at distance 10)
max_viewed_loaded_chunks_per_level = 16384  # the same for all players together, per level
max_viewed_ticking_chunks_per_level = 3528  # ticking, all players together, per level
admin_feedback_to_ops = true # operators see each other's commands ([name: ...], vanilla); false: only the log
accept_older_clients = false # true: clients of 1.20.5 to 26.4 join and play too, their packets translated (docs/hosting.md)

[world]
name = "world"               # the world folder
seed = ""                    # empty: a random seed on the first start
game_mode = "survival"       # survival, creative, adventure or spectator
difficulty = "easy"          # peaceful, easy, normal or hard
hardcore = false             # one life: a player who dies becomes a spectator
level_type = "minecraft:normal" # a new world's preset: minecraft:flat, large_biomes, amplified, single_biome_surface
generator_settings = "{}"    # a JSON object; minecraft:flat reads its layers and biome from it
generate_structures = true   # villages, temples, strongholds and the like in a new world

# Any other server.properties key, spelled as vanilla spells it, for example:
# spawn-protection = 16
# RCON (off unless enabled; a password under 16 characters leaves RCON off with a warning, the server still starts):
[properties]
# enable-rcon = true
# "rcon.port" = 25575
# "rcon.password" = "a long random string"

[engine]
path = ""                    # the game program; empty: the one installed beside horizon-server
resources = ""               # the prepared game files; empty: resources/ here, else the usual places
restart_on_crash = true      # start the game again when it crashes
low_memory = false           # true: no transparent huge pages, ~60 MB less idle for ~1 % more tick time
parallel_tick = false        # true: the tick shares its work among helper threads; "auto": it decides (docs/hosting.md)

[launch]
before = ""                  # a shell command run here before every start; the game starts only if it succeeds
wrapper = ""                 # a program the game runs through, like nice -n 5; it must run until the game ends
after = ""                   # a shell command run here each time the game stops, restarts or crashes
env = ""                     # variables for the game and the commands: NAME=value OTHER='two words'

[backups]
path = "backups"             # backup folder: relative to the server folder, or an absolute path on another drive
every = "6h"                 # automatic backups while the server runs: 30m, 6h, 1d...; "0" turns them off
keep = 12                    # automatic backups kept (backups made by hand are never deleted)
replaced_keep = 0            # replaced worlds kept in the backups folder (0: keep all)

[updates]
keep = 1                     # other releases kept by updates, besides the one in use and the one rollback goes to

[panel]
bind = "127.0.0.1:8130"      # the web panel: this computer only, or a tailnet address (100.x); "" turns it off
allow_public = false         # legacy, ignored: the panel is plain HTTP, so bind stays loopback/tailnet

[api]
bind = ""                    # the control API: "" a free port on 127.0.0.1; or a fixed one, like 127.0.0.1:8131 or a tailnet address (any address with tls = true)
token = ""                   # its token (16 characters or more); "" a new random one at every start
tls = false                  # true: serve HTTPS (PKCS12 keystore below, or a self-signed certificate in .horizon/); lets bind use any address
tls_keystore = ""            # PKCS12 keystore file, relative to the server folder; "" generates a self-signed one in .horizon/
tls_keystore_password = ""   # its password (HORIZON_API_TLS_KEYSTORE_PASSWORD overrides it)
allow_public = false         # legacy, ignored: plain HTTP keeps bind on loopback/tailnet (use tls = true for another address)

# A proxy handing players over between servers (docs/server.md). Not vanilla's accepts-transfers (the transfer packet).
[transfer]
enabled = false              # true: take a proxy's player-* requests; needs Velocity forwarding (forwarding.secret)
expect_seconds = 10          # how long a player the proxy announced is waited for, when it names no time
max_expect_seconds = 60      # the longest the proxy may ask for
max_expected = 64            # players waited for at once
max_freeze_seconds = 30      # the longest a player stays frozen while it is handed over
max_hold_seconds = 60        # the longest a player arriving from another server is held before it is dropped
stop_wait_seconds = 10       # a stop with players on waits this long for the proxy to move them out (0 to 60; 0: no wait)

# Post the chat, joins, leaves and deaths to a Discord channel, drawn like the in-game chat (docs/hosting.md)
[discord]
webhook = ""                 # the channel's webhook URL (a secret: anyone with it can post there); "" off
events = ["chat", "join", "leave", "death"]   # what is posted; "kick" too if you like
enabled = true               # false pauses it and keeps the webhook

# Horizon's anticheat (docs/anticheat.md) is on: `combat` drops invalid attacks and
# `ground` drops false ground claims; neither auto-kicks or auto-bans.
# timer, prediction and blatant only write logs/anticheat.log until configured otherwise. To change it:
# [anticheat]
# enabled = true             # false: the server checks only what vanilla checks
# alerts = true              # tell online moderators (alert_level = 2) in their chat; the console always is
# log = "logs/anticheat.log" # every flag, one line each
# [anticheat.timer]          # a sped-up game: more client ticks than the server's clock allows
# enabled = true             # false turns this check off
# mode = "log_only"          # disabled, log_only, alert_only, flag_only, flag_and_temporary_restriction
# restrict = 2               # the violation level from which temporary restrictions apply; 0: never
# alert = 5
# decay = 0.05               # violation level lost each second
# min_samples = 2            # minimum observation-window samples before alerting or restricting

# [antidupe]
# enabled = true             # record item provenance and report anomalies
# mode = "alert"             # "quarantine" also blocks transfers of held identities
# mod_copies = "allow"       # "alert" reports native inventory writes that make a copy
# track = "unstackable"      # "all" also tracks stackable items

# Fights follow 26.4's rules. For 1.8.9's (no attack cooldown or sweep, 1.8 weapon damage; docs/pvp.md):
# [combat]
# legacy = true

# A world's biome regions from mods are fixed when it is made (docs/design/mod-api/mod-biome-regions.md).
# When a mod with one is gone, the server refuses to start until you choose. To change it:
# [biome_regions]
# missing = "vanilla"        # generate vanilla's biomes where the missing mods' regions were; "refuse": don't start
# adopt_installed = true     # new chunks use the installed mods' regions (the world keeps its saved weights)
# Villagers that cannot move (a trading hall's cells, or riding) skip their brain, which cuts the lag of big halls;
# they keep trading and restocking (docs/server.md). Not vanilla, so off. Mobs push every mob they overlap, as
# vanilla does; a crowded pen costs the square of its crowd, and max_collisions caps it (the most other mobs one
# mob pushes per tick, pushes it receives counted; 0 = no cap, vanilla). To turn them on:
# [entities]
# villager_lobotomize = true
# villager_lobotomize_check_interval = 100   # ticks between rechecks of whether a villager can move
# max_collisions = 8
# despawn_range_hard = 80                    # immediate despawn radius in blocks (vanilla: 128, water_ambient: 64; keep well above 24 so mobs still spawn)
# despawn_range_soft = 28                    # idle random-despawn start radius in blocks (vanilla: 32; must be < hard)
# [entities.spawn_limits]                    # per-category natural spawn caps; omitted keys keep vanilla, 0 disables
# monster = 35
# ambient = 2
# water_ambient = 5

# Set individual toggles to disable vanilla chunk loaders or duplication (docs/server.md).
# [exploits]
# disable_rail_duplication = true
# disable_carpet_duplication = true
# disable_gravity_block_duplication = true
# disable_tnt_duplication = true
# disable_vanilla_chunk_loaders = true  # load travel destinations without ticking them

# Players in separate areas of a level are ticked in parallel, each area (a region) on a thread of its own
# (docs/hosting.md). Not vanilla's serial tick, so off. To turn it on:
# [regions]
# enabled = true
#
# A mod may fetch a URL (`http_get`) only when its own manifest asks for it AND its table here lists the host.
# Nothing is allowed by default. One table per mod id; a host is `name` (port 80 or 443) or `name:port`:
# [mod_http.some_mod]
# hosts = ["api.example.com", "status.example.com:8443"]
# local_hosts = ["nas.lan:8080"]   # names that may resolve to a local address (a name in hosts may not)
# max_body_kib = 1024        # the longest response body, 1 to 8192
# timeout_seconds = 10       # the longest a request may take, 1 to 30
#
# Server-side virtual operator for driving player-scoped mod commands and menus from the console/RCON (`vop`).
# Hidden from players, tab list, `/list`, sleep voting, and mob caps. Off by default:
# [virtual_operator]
# enabled = true
# name = "VirtualOp"         # 1 to 16 printable ASCII characters without spaces
# uuid = ""                  # optional fixed UUID; empty derives a deterministic VirtualOperator v3 UUID
# log_capacity = 256         # bounded in-memory capture ring buffer size (16 to 4096)
"##;

/// Each typed setting: its section, its name, and the vanilla key it writes.
pub const TYPED: [(&str, &str, &str); 24] = [
    ("server", "motd", "motd"),
    ("server", "port", "server-port"),
    ("server", "bind", "server-ip"),
    ("server", "max_players", "max-players"),
    ("server", "online_mode", "online-mode"),
    ("server", "whitelist", "white-list"),
    ("server", "enforce_whitelist", "enforce-whitelist"),
    ("server", "view_distance", "view-distance"),
    ("server", "simulation_distance", "simulation-distance"),
    ("server", "max_view_distance", "horizon-max-view-distance"),
    (
        "server",
        "max_viewed_loaded_chunks",
        "horizon-max-viewed-loaded-chunks",
    ),
    (
        "server",
        "max_viewed_ticking_chunks",
        "horizon-max-viewed-ticking-chunks",
    ),
    (
        "server",
        "max_viewed_loaded_chunks_per_level",
        "horizon-max-viewed-loaded-chunks-per-level",
    ),
    (
        "server",
        "max_viewed_ticking_chunks_per_level",
        "horizon-max-viewed-ticking-chunks-per-level",
    ),
    (
        "server",
        "admin_feedback_to_ops",
        "horizon-admin-feedback-to-ops",
    ),
    (
        "server",
        "accept_older_clients",
        "horizon-accept-older-clients",
    ),
    ("world", "name", "level-name"),
    ("world", "seed", "level-seed"),
    ("world", "game_mode", "gamemode"),
    ("world", "difficulty", "difficulty"),
    ("world", "hardcore", "hardcore"),
    ("world", "level_type", "level-type"),
    ("world", "generator_settings", "generator-settings"),
    ("world", "generate_structures", "generate-structures"),
];

/// The typed settings a `server.toml` from before they were typed sets under `[properties]`: there, and not
/// in `[world]`, they are taken as the typed setting rather than refused ([`Config::parse`]).
const ONCE_UNTYPED: [(&str, &str); 3] = [
    ("level_type", "level-type"),
    ("generator_settings", "generator-settings"),
    ("generate_structures", "generate-structures"),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: Server,
    #[serde(default)]
    pub world: World,
    #[serde(default)]
    pub properties: BTreeMap<String, toml::Value>,
    #[serde(default)]
    pub engine: Engine,
    /// The owner's commands around the game (launch.rs).
    #[serde(default)]
    pub launch: Launch,
    #[serde(default)]
    pub backups: Backups,
    #[serde(default)]
    pub updates: Updates,
    #[serde(default)]
    pub panel: Panel,
    #[serde(default)]
    pub api: Api,
    /// A proxy's hand-overs (docs/server.md), passed to the game as `--transfers`.
    #[serde(default)]
    pub transfer: Transfer,
    /// Chat and players posted to a Discord channel (discord.rs).
    #[serde(default)]
    pub discord: Discord,
    /// The game reads this section itself (docs/anticheat.md); written only when it isn't the default.
    #[serde(default, skip_serializing_if = "anticheat_default")]
    pub anticheat: horizon_anticheat::Config,
    /// Opt-in item provenance.
    #[serde(default, skip_serializing_if = "horizon_antidupe::Config::is_default")]
    pub antidupe: horizon_antidupe::Config,
    /// The removed built-in filter's section: the game still reads its word list for mods'
    /// `text_allowed` (docs/mutes.md), so it is kept as written, also when the file is written anew.
    #[serde(
        default,
        rename = "chat_filter",
        skip_serializing_if = "Option::is_none"
    )]
    pub removed_filter: Option<toml::Table>,
    /// The game reads this section itself (docs/hosting.md); written only when it allows a start.
    #[serde(default, skip_serializing_if = "MissingMods::is_default")]
    pub missing_mods: MissingMods,
    /// A one-time prune of barely visited chunks before a start (prune.rs); written only when set.
    #[serde(default, skip_serializing_if = "crate::prune::Settings::is_default")]
    pub prune_chunks: crate::prune::Settings,
    /// The game reads this section itself (docs/pvp.md); written only when it isn't the default.
    #[serde(default, skip_serializing_if = "Combat::is_default")]
    pub combat: Combat,
    /// The game reads this section itself (game/interface/dedicated/biome_regions.rs); written only when it
    /// isn't the default.
    #[serde(default, skip_serializing_if = "BiomeRegions::is_default")]
    pub biome_regions: BiomeRegions,
    /// `[entities]` (docs/server.md): mob settings passed to the game; written only when it isn't the default.
    #[serde(default, skip_serializing_if = "Entities::is_default")]
    pub entities: Entities,
    /// `[exploits]` (docs/server.md): opt-in chunk loading and duplication toggles, read by the game; written only when not default.
    #[serde(default, skip_serializing_if = "Exploits::is_default")]
    pub exploits: Exploits,
    /// `[regions]` (docs/hosting.md): region ticking, passed to the game; written only when it isn't the default.
    #[serde(default, skip_serializing_if = "Regions::is_default")]
    pub regions: Regions,
    /// `[mod_http.<mod id>]` (docs/modding/src/how-to/world/http-requests.md): the hosts a mod may reach with
    /// `http_get`; the game enforces it. Written only when a mod has a table.
    #[serde(default, skip_serializing_if = "ModHttp::is_default")]
    pub mod_http: ModHttp,
    /// `[proxy]` (docs/hosting.md): the supervisor owns the public port and the game listens behind it;
    /// written only when it isn't the default.
    #[serde(default, skip_serializing_if = "Proxy::is_default")]
    pub proxy: Proxy,
    /// `[virtual_operator]`: opt-in server-side virtual admin actor for the console (`vop`);
    /// written only when it isn't the default.
    #[serde(default, skip_serializing_if = "VirtualOperatorConfig::is_default")]
    pub virtual_operator: VirtualOperatorConfig,
}

/// `[regions]`: `enabled = true` ticks the world by resident regions on threads of their own (the game's
/// `game/runtime/regions.rs`): players in separate areas of a level are ticked in parallel. Off by default; with it off the
/// tick is vanilla's serial one. A region stays on its own thread, ticks on its own schedule and splits and merges by
/// itself: `resident_ticks`, the ticks before it came home, and `deadline_ms`, how long a tick waited for its
/// regions, are gone, and a file that still has them loads and ignores them. `[engine] parallel_tick` alone never turns it on. The
/// environment variables `HORIZON_REGIONS=0`, `HORIZON_PARALLEL_TICK=0` and `HORIZON_REGION_THREADS=0` still override it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Regions {
    pub enabled: bool,
    /// Removed: read so an older `server.toml` still loads, never used or written.
    #[serde(skip_serializing)]
    pub deadline_ms: Option<u32>,
    /// Removed: read so an older `server.toml` still loads, never used or written.
    #[serde(skip_serializing)]
    pub resident_ticks: Option<u32>,
}
impl Regions {
    fn is_default(&self) -> bool {
        self.enabled == Self::default().enabled
    }
}

/// `[proxy]`: the supervisor listens on `server.port` and signs players in itself (proxy/mod.rs), and the
/// game listens on 127.0.0.1 behind it, with Velocity forwarding. Off by default. Read when horizon-server
/// starts: turning it on or off needs a restart of horizon-server, not only of the game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proxy {
    pub enabled: bool,
    /// The port the game listens on, on 127.0.0.1; 0 takes a free one at every start of horizon-server.
    pub game_port: u16,
    /// How long a player is held through a restart before it is sent away if the game isn't back.
    pub hold_seconds: u32,
}

impl Default for Proxy {
    fn default() -> Self {
        Self {
            enabled: false,
            game_port: 0,
            hold_seconds: 60,
        }
    }
}

impl Proxy {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `[entities]`: `villager_lobotomize = true` skips the brain of villagers that cannot move (stuck in a cell,
/// riding something), rechecked every `villager_lobotomize_check_interval` ticks. The game reads it from the
/// same file (game/interface/dedicated/mod.rs, `load_entities`).
/// `[entities]`: `dab = true` runs a mob's AI less often the farther it is from the nearest player (Pufferfish's
/// dynamic activation of brain; crates/horizon-client/src/mobs/dab.rs). Off by default: it is not vanilla's
/// behaviour. A mob farther than `dab_start_distance` blocks runs its AI every
/// `clamp(distance² >> dab_activation_dist_mod, 1, dab_max_tick_freq)` ticks. `max_collisions = N` limits how many
/// other mobs one mob pushes in a tick (pushes it receives count too); 0 is vanilla's behaviour, no cap.
/// `[entities.spawn_limits]` overrides vanilla's per-category natural mob spawn caps (`None` = vanilla default,
/// `0` = disabled), and `despawn_range_hard` / `despawn_range_soft` tune vanilla's 128/32 despawn distances
/// (`None` = vanilla default; `despawn_range_hard` up to 128, `despawn_range_soft` anywhere in `1..hard`;
/// `water_ambient` stays capped at vanilla's 64 when `despawn_range_hard > 64`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Entities {
    pub villager_lobotomize: bool,
    pub villager_lobotomize_check_interval: u32,
    pub dab: bool,
    pub dab_start_distance: u32,
    pub dab_max_tick_freq: u32,
    pub dab_activation_dist_mod: u32,
    pub max_collisions: u32,
    #[serde(default, skip_serializing_if = "SpawnLimitsConfig::is_default")]
    pub spawn_limits: SpawnLimitsConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub despawn_range_hard: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub despawn_range_soft: Option<u32>,
}
impl Default for Entities {
    fn default() -> Self {
        Self {
            villager_lobotomize: false,
            // Must match `mobs::villager::lobotomy::DEFAULT_INTERVAL` in horizon-client (this crate cannot depend on it).
            villager_lobotomize_check_interval: 100,
            dab: false,
            dab_start_distance: 12,
            dab_max_tick_freq: 20,
            dab_activation_dist_mod: 8,
            max_collisions: 0,
            spawn_limits: SpawnLimitsConfig::default(),
            despawn_range_hard: None,
            despawn_range_soft: None,
        }
    }
}
impl Entities {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
    fn check(&self) -> Result<(), String> {
        if self.dab_max_tick_freq == 0 {
            return Err("entities.dab_max_tick_freq must be at least 1".into());
        }
        if self.dab_activation_dist_mod > 30 {
            return Err("entities.dab_activation_dist_mod must be 30 or less".into());
        }
        self.spawn_limits.check()?;
        check_despawn_ranges(self.despawn_range_soft, self.despawn_range_hard)?;
        Ok(())
    }
}

/// `[combat]`: `legacy = true` resolves the players' melee hits by 1.8.9's rules (no attack cooldown or sweep,
/// 1.8.9 weapon damage). The game reads it from the same file (game/interface/dedicated/mod.rs, `load_combat`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Combat {
    pub legacy: bool,
}
impl Combat {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `[missing_mods]`: `allow = true` opens a world saved with mods that are not loaded now instead of refusing
/// it (docs/hosting.md). The game reads it from the same file (game/interface/dedicated/missing_mods.rs), so the
/// supervisor only has to keep it; without this section it would refuse a file that has one as unknown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MissingMods {
    pub allow: bool,
}
impl MissingMods {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn anticheat_default(c: &horizon_anticheat::Config) -> bool {
    *c == horizon_anticheat::Config::default()
}

const EVENTS: [&str; 6] = ["chat", "join", "leave", "death", "kick", "announce"];

/// The `[discord]` table of server.toml.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Discord {
    pub enabled: bool,
    pub webhook: String,
    pub events: Vec<String>,
}

impl Default for Discord {
    fn default() -> Self {
        Self {
            enabled: true,
            webhook: String::new(),
            events: ["chat", "join", "leave", "death"].map(String::from).into(),
        }
    }
}

impl Discord {
    pub fn check(&self) -> Result<(), String> {
        let hook = self.webhook.trim();
        let discord = [
            "discord.com",
            "discordapp.com",
            "ptb.discord.com",
            "canary.discord.com",
        ];
        if !hook.is_empty()
            && !discord.iter().any(|host| {
                hook.strip_prefix("https://")
                    .and_then(|h| h.strip_prefix(host))
                    .is_some_and(|path| path.starts_with("/api/webhooks/"))
            })
        {
            return Err("discord.webhook must be a Discord webhook URL (https://discord.com/api/webhooks/...)".into());
        }
        match self.events.iter().find(|e| !EVENTS.contains(&e.as_str())) {
            Some(e) => Err(format!(
                "discord.events has \"{e}\": use {}",
                EVENTS.join(", ")
            )),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub motd: String,
    pub port: u16,
    pub bind: String,
    pub max_players: u32,
    pub online_mode: bool,
    pub whitelist: bool,
    pub enforce_whitelist: bool,
    pub view_distance: u32,
    pub simulation_distance: u32,
    /// Horizon's far ring (docs/hosting.md): saved chunks sent past `view_distance`, up to this; 0 is off.
    pub max_view_distance: u32,
    /// Viewed levels (docs/hosting.md): the chunks mods may keep loaded for one player in one other
    /// level (at most 4489 columns; a higher value is lowered with a warning, and an older
    /// Horizon client gets at most 2048), the ticking ones among them, and the same for all
    /// players together in one level.
    pub max_viewed_loaded_chunks: u32,
    pub max_viewed_ticking_chunks: u32,
    pub max_viewed_loaded_chunks_per_level: u32,
    pub max_viewed_ticking_chunks_per_level: u32,
    /// Whether operators get each other's command feedback (`[name: ...]`, vanilla's broadcastToAdmins);
    /// false leaves it to the console's log, so nobody in game sees an operator's commands.
    pub admin_feedback_to_ops: bool,
    /// Whether 26.2 clients may join, their packets translated (horizon-protocol's `ClientSession`); off, they
    /// are turned away as vanilla turns away any other release.
    pub accept_older_clients: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct World {
    pub name: String,
    /// A number or any text (vanilla hashes text); empty for a random seed.
    #[serde(deserialize_with = "text_or_number")]
    pub seed: String,
    pub game_mode: String,
    pub difficulty: String,
    pub hardcore: bool,
    /// The world preset a new world is made with (`level-type`); vanilla lower-cases it, and an id it
    /// doesn't know makes a `minecraft:normal` world with a warning.
    pub level_type: String,
    /// `generator-settings`: a JSON object, which only `minecraft:flat` reads.
    pub generator_settings: String,
    pub generate_structures: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Engine {
    pub path: String,
    pub resources: String,
    pub restart_on_crash: bool,
    /// The game without transparent huge pages (docs/hosting.md): less memory, slightly slower ticks.
    pub low_memory: bool,
    /// The game's parallel tick phases (`HORIZON_PARALLEL_TICK=1`, or `auto` for the machine to decide),
    /// for hosts that cannot set the variable.
    pub parallel_tick: ParallelTick,
}

/// `[engine] parallel_tick`: whether the server tick shares its parallel phases' work among helper
/// threads, and whether it always does or only while it is heavy (docs/hosting.md).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParallelTick {
    /// Every tick stays on one thread: vanilla's, and the default.
    #[default]
    Off,
    /// Every tick's parallel phases share their work.
    On,
    /// The game decides between ticks: Auto shares the heavy ones only.
    Auto,
}

impl Serialize for ParallelTick {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => s.serialize_bool(false),
            Self::On => s.serialize_bool(true),
            Self::Auto => s.serialize_str("auto"),
        }
    }
}

impl<'de> Deserialize<'de> for ParallelTick {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Bool(bool),
            Text(String),
        }
        // A value that is neither, a number or a table, is refused with what it takes too: serde's
        // own "did not match any variant" alone would not name the setting or its values.
        let value = Value::deserialize(d).map_err(|e| {
            D::Error::custom(format!("parallel_tick: {e}; use true, false or \"auto\""))
        })?;
        match value {
            Value::Bool(on) => Ok(if on { Self::On } else { Self::Off }),
            // `"auto"`: the game decides. A quoted `true` or `false` reads as it does unquoted.
            Value::Text(text) => match text.as_str() {
                "auto" => Ok(Self::Auto),
                "true" => Ok(Self::On),
                "false" => Ok(Self::Off),
                other => Err(D::Error::custom(format!(
                    "parallel_tick is {other:?}: use true, false or \"auto\""
                ))),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Panel {
    pub bind: String,
    /// Kept so older files still parse; ignored. The panel is plain HTTP, so no setting opens it beyond
    /// loopback/tailnet (see [`listen_address`]).
    pub allow_public: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8130".into(),
            allow_public: false,
        }
    }
}

impl Panel {
    /// Where the panel listens; `None` when it is off.
    pub fn address(&self) -> Result<Option<std::net::SocketAddr>, String> {
        listen_address("panel", &self.bind, 8130, false)
    }
}

/// The control API's fixed address, token and optional TLS settings (docs/api/server.md); by default
/// a free port on 127.0.0.1, a random token and plain HTTP, written to `.horizon/api.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Api {
    pub bind: String,
    pub token: String,
    /// Serve HTTPS using `management_tls.rs`. When `true`, `bind` accepts any address, `0.0.0.0` included.
    pub tls: bool,
    /// PKCS12 keystore file (relative to the server folder). Empty generates a self-signed one in `.horizon/`.
    pub tls_keystore: String,
    /// Password for `tls_keystore`; overridden by `HORIZON_API_TLS_KEYSTORE_PASSWORD`.
    pub tls_keystore_password: String,
    /// Kept so older files still parse; ignored. Plain HTTP stays on loopback/tailnet (see [`listen_address`]).
    pub allow_public: bool,
}

impl Api {
    /// Where the API listens: `bind`, or a free port on 127.0.0.1.
    pub fn address(&self) -> Result<std::net::SocketAddr, String> {
        Ok(listen_address("api", &self.bind, 8131, self.tls)?
            .unwrap_or_else(|| (std::net::Ipv4Addr::LOCALHOST, 0).into()))
    }

    fn check(&self) -> Result<(), String> {
        let address = self.address()?;
        let token = self.token.trim();
        if !token.is_empty() && (token.len() < 16 || token.chars().any(|c| !c.is_ascii_graphic())) {
            return Err(
                "api.token must be 16 characters or more, without spaces (or \"\": a random one)"
                    .into(),
            );
        }
        if !token.is_empty() && token.len() < 32 && !private(address.ip()) {
            return Err(
                "api.token must be 32 characters or more when api.bind is not loopback or tailnet \
                 (or \"\": a random one)"
                    .into(),
            );
        }
        Ok(())
    }
}

/// A `bind` setting: `None` when empty; without TLS, anything but this computer or the tailnet is refused,
/// with no override. Plain HTTP would put the API token (or a panel session) on the wire in cleartext — full
/// console to anyone who can sniff or guess the path. `allow_public` stays in the structs only so older files
/// still parse; it no longer opens anything.
fn listen_address(
    what: &str,
    bind: &str,
    example_port: u16,
    tls: bool,
) -> Result<Option<std::net::SocketAddr>, String> {
    if bind.trim().is_empty() {
        return Ok(None);
    }
    let address: std::net::SocketAddr = bind.trim().parse().map_err(|_| {
        format!(
            "{what}.bind is \"{bind}\": use an address and a port, like 127.0.0.1:{example_port}"
        )
    })?;
    if !tls && !private(address.ip()) {
        let tls_hint = if what == "api" {
            ", or set [api] tls = true"
        } else {
            ""
        };
        return Err(format!(
            "{what}.bind is \"{bind}\": the {what} is plain HTTP and listens only on this computer \
             (127.0.0.1) or a tailnet address (100.64.0.0/10, fd7a:115c:a1e0::/48); allow_public cannot \
             open it further. Reach it from elsewhere over Tailscale or SSH forwarding, put a TLS \
             reverse proxy in front of a loopback or tailnet bind{tls_hint}"
        ));
    }
    Ok(Some(address))
}

/// Loopback, or a Tailscale address: reachable only from this computer or the owner's tailnet.
pub fn private(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback() || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0]
        }
    }
}

/// `[transfer]`: a proxy moving players between this server and others (docs/server.md, the game's
/// `lan/arrivals.rs`). Off by default. The supervisor passes it to the game as `--transfers`, not as a
/// server.properties key, which stays vanilla's; and it is not vanilla's `accepts-transfers`, which is about the
/// transfer packet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Transfer {
    pub enabled: bool,
    pub expect_seconds: u32,
    pub max_expect_seconds: u32,
    pub max_expected: u32,
    pub max_freeze_seconds: u32,
    pub max_hold_seconds: u32,
    pub stop_wait_seconds: u32,
}

impl Default for Transfer {
    fn default() -> Self {
        Self {
            enabled: false,
            expect_seconds: 10,
            max_expect_seconds: 60,
            max_expected: 64,
            max_freeze_seconds: 30,
            max_hold_seconds: 60,
            stop_wait_seconds: 10,
        }
    }
}

impl Transfer {
    fn check(&self) -> Result<(), String> {
        for (name, n) in [
            ("expect_seconds", self.expect_seconds),
            ("max_expect_seconds", self.max_expect_seconds),
            ("max_expected", self.max_expected),
            ("max_freeze_seconds", self.max_freeze_seconds),
            ("max_hold_seconds", self.max_hold_seconds),
        ] {
            if n == 0 {
                return Err(format!("transfer.{name} must be above zero"));
            }
        }
        if self.expect_seconds > self.max_expect_seconds {
            return Err("transfer.expect_seconds is above transfer.max_expect_seconds".into());
        }
        // The supervisor kills a game that has not stopped within STOP_TIMEOUT: the wait must leave
        // time for the saves (the game caps the wait with a freeze at 90 s).
        if self.stop_wait_seconds > 60 {
            return Err("transfer.stop_wait_seconds is above 60".into());
        }
        // The game cuts the wait at 90 s: past it, no hand-over could start during a stop.
        if self.stop_wait_seconds > 0
            && u64::from(self.stop_wait_seconds) + u64::from(self.max_freeze_seconds) > 90
        {
            return Err(
                "transfer.stop_wait_seconds and transfer.max_freeze_seconds add up to more than 90: no hand-over could start during a stop (lower one, or set stop_wait_seconds = 0)"
                    .into(),
            );
        }
        Ok(())
    }

    /// The game's `--transfers` value, when the section turns transfers on.
    pub fn engine_arg(&self) -> Option<String> {
        self.enabled.then(|| {
            format!(
                "expect_seconds={},max_expect_seconds={},max_expected={},max_freeze_seconds={},max_hold_seconds={},stop_wait_seconds={}",
                self.expect_seconds,
                self.max_expect_seconds,
                self.max_expected,
                self.max_freeze_seconds,
                self.max_hold_seconds,
                self.stop_wait_seconds
            )
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Backups {
    /// Relative to the server folder, or absolute (for a backup drive).
    pub path: String,
    pub every: String,
    pub keep: u32,
    /// `replaced-<time>/` worlds kept in the backup folder; 0 keeps all.
    pub replaced_keep: u32,
}

impl Backups {
    fn check(&self, world: &str) -> Result<(), String> {
        if self.path.trim().is_empty() || self.path.contains('\0') {
            return Err(
                "backups.path must name a folder (use \"backups\" for the folder beside the server)"
                    .into(),
            );
        }
        let path = Path::new(&self.path);
        if !path.is_absolute() && !path.has_root() {
            // What the relative path names from the server folder: refuse the world and the
            // supervisor's own `.horizon` folder, which holds restore scratch space. A leading
            // `..` that leaves the server folder is not ours to judge lexically.
            let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
            let mut above_server = false;
            for part in path.components() {
                match part {
                    std::path::Component::Normal(part) => parts.push(part),
                    std::path::Component::ParentDir => {
                        if parts.pop().is_none() {
                            above_server = true;
                        }
                    }
                    std::path::Component::CurDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_) => {}
                }
            }
            if !above_server {
                if parts
                    .first()
                    .is_some_and(|part| *part == std::ffi::OsStr::new(world))
                {
                    return Err(format!(
                        "backups.path {:?} must be outside the world folder {world:?}",
                        self.path
                    ));
                }
                if parts
                    .first()
                    .is_some_and(|part| *part == std::ffi::OsStr::new(".horizon"))
                {
                    return Err(format!(
                        "backups.path {:?} must not be inside .horizon",
                        self.path
                    ));
                }
            }
        }
        Ok(())
    }

    /// The automatic backup period, or `None` when disabled.
    pub fn interval(&self) -> Result<Option<std::time::Duration>, String> {
        let every = self.every.trim();
        if every == "0" || every.is_empty() {
            return Ok(None);
        }
        let unit_at = every.char_indices().last().map_or(0, |(i, _)| i);
        let (number, unit) = every.split_at(unit_at);
        let n: u64 = number.trim().parse().map_err(|_| {
            format!("backups.every is {every:?}: use a number and m, h or d, like \"6h\"")
        })?;
        let secs = match unit {
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => {
                return Err(format!(
                    "backups.every is {every:?}: use a number and m, h or d, like \"6h\""
                ));
            }
        };
        let total = n
            .checked_mul(secs)
            .ok_or_else(|| format!("backups.every is {every:?}: too long"))?;
        Ok((n > 0).then(|| std::time::Duration::from_secs(total)))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    /// Releases kept in `releases/` after an update besides the one in use and the one `rollback` goes
    /// back to (the supervisor's update pruning policy).
    pub keep: u32,
}

impl Default for Updates {
    fn default() -> Self {
        Self { keep: 1 }
    }
}

impl Default for Server {
    fn default() -> Self {
        Self {
            motd: "A Minecraft Server".into(),
            port: 25565,
            bind: String::new(),
            max_players: 20,
            online_mode: true,
            whitelist: true,
            enforce_whitelist: false,
            view_distance: 10,
            simulation_distance: 10,
            max_view_distance: 0,
            max_viewed_loaded_chunks: 2048,
            max_viewed_ticking_chunks: 441,
            max_viewed_loaded_chunks_per_level: 2048 * 8,
            max_viewed_ticking_chunks_per_level: 441 * 8,
            admin_feedback_to_ops: true,
            accept_older_clients: false,
        }
    }
}
impl Default for World {
    fn default() -> Self {
        Self {
            name: "world".into(),
            seed: String::new(),
            game_mode: "survival".into(),
            difficulty: "easy".into(),
            hardcore: false,
            level_type: "minecraft:normal".into(),
            generator_settings: "{}".into(),
            generate_structures: true,
        }
    }
}
impl Default for Engine {
    fn default() -> Self {
        Self {
            path: String::new(),
            resources: String::new(),
            restart_on_crash: true,
            low_memory: false,
            parallel_tick: ParallelTick::Off,
        }
    }
}

impl Default for Backups {
    fn default() -> Self {
        Self {
            path: "backups".into(),
            every: "6h".into(),
            keep: 12,
            replaced_keep: 0,
        }
    }
}

fn text_or_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Seed {
        Text(String),
        Number(i64),
    }
    Ok(match Seed::deserialize(d)? {
        Seed::Text(s) => s,
        Seed::Number(n) => n.to_string(),
    })
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        config.adopt_once_untyped(text);
        config.check()?;
        Ok(config)
    }

    /// A setting of [`ONCE_UNTYPED`] that `[properties]` sets and `[world]` doesn't: the typed setting, so a
    /// `server.toml` written before it was typed still starts. Set in both, it stays in `[properties]` and
    /// [`Config::check`] refuses it.
    fn adopt_once_untyped(&mut self, text: &str) {
        let written: toml::Table = toml::from_str(text).unwrap_or_default();
        let in_world = |field: &str| {
            written
                .get("world")
                .and_then(toml::Value::as_table)
                .is_some_and(|w| w.contains_key(field))
        };
        let mut world = toml::Table::try_from(&self.world).expect("[world] is a table");
        for (field, key) in ONCE_UNTYPED {
            let Some(value) = self.properties.get(key).filter(|_| !in_world(field)) else {
                continue;
            };
            // Only a scalar can be a `server.properties` value: anything else
            // (an array, or a table from an unquoted dotted key) is left for
            // `check` to refuse instead of being read as `false`.
            if !matches!(
                value,
                toml::Value::String(_)
                    | toml::Value::Integer(_)
                    | toml::Value::Float(_)
                    | toml::Value::Boolean(_)
            ) {
                continue;
            }
            if let Some(typed) = typed_value(&property_text(value), &world[field]) {
                world.insert(field.into(), typed);
                self.properties.remove(key);
            }
        }
        if let Ok(adopted) = world.try_into() {
            self.world = adopted;
        }
    }

    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e} (run `horizon-server init` first)", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let w = &self.world;
        if !GAME_MODES.contains(&w.game_mode.as_str()) {
            return Err(format!(
                "world.game_mode is \"{}\": use {}",
                w.game_mode,
                GAME_MODES.join(", ")
            ));
        }
        if !DIFFICULTIES.contains(&w.difficulty.as_str()) {
            return Err(format!(
                "world.difficulty is \"{}\": use {}",
                w.difficulty,
                DIFFICULTIES.join(", ")
            ));
        }
        // Not the server folder itself, nor one of the supervisor's own folders in it.
        if w.name.is_empty()
            || w.name.contains(['/', '\\'])
            // `D:x` leaves the server folder for drive D on Windows.
            || matches!(w.name.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
            || matches!(
                w.name.as_str(),
                "." | ".." | "backups" | "logs" | ".horizon"
            )
        {
            return Err(format!(
                "world.name \"{}\" must be a folder name, without slashes or a drive",
                w.name
            ));
        }
        // Read as the game reads it, so a value the game would refuse at its start is refused here.
        let mut settings = Properties::default();
        settings.put("generator-settings", w.generator_settings.clone());
        ServerProperties::new(settings, &mut SystemEntropy::default()).map_err(|e| {
            format!(
                "world.generator_settings is {:?}: it must be a JSON object ({e})",
                w.generator_settings
            )
        })?;
        self.backups.check(&w.name)?;
        self.backups.interval()?;
        self.panel.address()?;
        self.api.check()?;
        self.transfer.check()?;
        if self.entities.villager_lobotomize_check_interval == 0 {
            return Err("entities.villager_lobotomize_check_interval must be above zero".into());
        }
        self.discord.check()?;
        self.anticheat.check()?;
        self.antidupe.check()?;
        self.prune_chunks.check()?;
        self.entities.check()?;
        self.mod_http.check()?;
        self.virtual_operator.check()?;
        self.launch.check()?;
        // The approved engine is held open from its check to its start; a wrapper would start it
        // again by itself, past that check.
        if !self.launch.wrapper.trim().is_empty() && !self.mod_http.is_default() {
            return Err("launch.wrapper can't be used with [mod_http]: remove one of them".into());
        }
        if !(1..=3600).contains(&self.proxy.hold_seconds) {
            return Err("proxy.hold_seconds must be from 1 to 3600".into());
        }
        if self.proxy.enabled && self.proxy.game_port == self.server.port {
            return Err("proxy.game_port is server.port: the game listens behind the proxy, on its own port".into());
        }
        // The game opens these as given, reading them, appending player text or rewriting them,
        // so they stay in the server folder: not absolute, not up a level, no drive (`C:x`) on
        // Windows.
        let words_file = self
            .removed_filter
            .as_ref()
            .and_then(|section| section.get("words_file"))
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        for (what, path) in [
            ("chat_filter.words_file", words_file),
            ("anticheat.log", self.anticheat.log.as_str()),
        ] {
            let p = Path::new(path);
            if p.is_absolute()
                || p.has_root()
                || path.contains(':')
                || path.split(['/', '\\']).any(|part| part == "..")
            {
                return Err(format!(
                    "{what} {path:?} must be a path inside the server folder"
                ));
            }
        }
        if self.server.port == 0 {
            return Err("server.port must be a port number from 1 to 65535".into());
        }
        // `config set` refuses a `backups.keep` outside this range (`BACKUPS_KEEP`); a file edited by
        // hand must not get past it with 0, which deletes every automatic backup right after it is made
        // (`backup::prune`), the new one included. `backups.every = "0"` is how automatic backups go off.
        let range = BACKUPS_KEEP;
        if !range.contains(&i64::from(self.backups.keep)) {
            return Err(format!(
                "backups.keep is {}: use {} to {} (to stop automatic backups, set backups.every = \"0\")",
                self.backups.keep,
                range.start(),
                range.end()
            ));
        }
        let range = BACKUPS_REPLACED_KEEP;
        if !range.contains(&i64::from(self.backups.replaced_keep)) {
            return Err(format!(
                "backups.replaced_keep is {}: use {} to {} (0 keeps every replaced world)",
                self.backups.replaced_keep,
                range.start(),
                range.end()
            ));
        }
        // The game reads these properties as Java ints; a larger number fails to parse and is silently
        // replaced by the default (20, 10). Smaller or larger values it clamps itself, so only these are refused.
        let server = &self.server;
        for (name, value) in [
            ("max_players", server.max_players),
            ("view_distance", server.view_distance),
            ("simulation_distance", server.simulation_distance),
            ("max_view_distance", server.max_view_distance),
        ] {
            if i32::try_from(value).is_err() {
                return Err(format!(
                    "server.{name} is {value}: use at most {}",
                    i32::MAX
                ));
            }
        }
        if let Some((section, field, key)) =
            TYPED.iter().find(|t| self.properties.contains_key(t.2))
        {
            return Err(format!(
                "[properties] sets {key}: set {section}.{field} instead"
            ));
        }
        // TOML reads an unquoted dotted key as a table. Passing it on would set
        // its parent key to a mangled value in server.properties and lose the
        // setting the owner meant.
        if let Some((key, value)) = self.properties.iter().find(|(_, value)| {
            !matches!(
                value,
                toml::Value::String(_)
                    | toml::Value::Integer(_)
                    | toml::Value::Float(_)
                    | toml::Value::Boolean(_)
            )
        }) {
            let how = match value {
                toml::Value::Table(table) => format!(
                    "quote it, like \"{}\": an unquoted dotted key makes a table there",
                    dotted_leaf(key, table)
                ),
                toml::Value::Array(_) => "server.properties holds one value per key".to_owned(),
                _ => "write one value".to_owned(),
            };
            return Err(format!("[properties] {key}: {how}"));
        }
        Ok(())
    }

    /// The vanilla keys and values this configuration sets, typed settings first.
    pub fn vanilla(&self) -> Vec<(String, String)> {
        let table = toml::Table::try_from(self).expect("a configuration is a table");
        let mut out: Vec<(String, String)> = TYPED
            .iter()
            .map(|(section, field, key)| {
                ((*key).to_owned(), property_text(&table[*section][*field]))
            })
            .collect();
        // As the game stores them when it starts (lower-cased, the JSON compact), so its rewrite of
        // server.properties is no change for `sync_back` to copy into server.toml.
        const STORED: [&str; 2] = ["level-type", "generator-settings"];
        let mut world = Properties::default();
        for (key, value) in out.iter().filter(|(k, _)| STORED.contains(&k.as_str())) {
            world.put(key, value.clone());
        }
        if let Ok(read) = ServerProperties::new(world, &mut SystemEntropy::default()) {
            for (key, value) in out.iter_mut().filter(|(k, _)| STORED.contains(&k.as_str())) {
                if let Some(stored) = read.raw.get(key) {
                    *value = stored.to_owned();
                }
            }
        }
        out.extend(
            self.properties
                .iter()
                .map(|(k, v)| (k.clone(), property_text(v))),
        );
        // Behind the proxy the game listens where only it goes (`game_port` is set once the proxy runs).
        if self.proxy.enabled && self.proxy.game_port != 0 {
            for (key, value) in [
                ("server-ip".to_owned(), "127.0.0.1".to_owned()),
                ("server-port".to_owned(), self.proxy.game_port.to_string()),
                ("online-mode".to_owned(), "false".to_owned()),
            ] {
                match out.iter_mut().find(|(k, _)| *k == key) {
                    Some(slot) => slot.1 = value,
                    None => out.push((key, value)),
                }
            }
        }
        out
    }

    /// Writes this configuration into `server.properties`, keeping the keys it doesn't set. Returns what it
    /// wrote, for [`sync_back`]. A file (or link) that exists but can't be read or parsed is left as it is
    /// and is an error: writing over it would lose the owner's other keys. (The game refuses an unparsable
    /// file too.)
    pub fn write_properties(&self, dir: &Path) -> std::io::Result<Vec<(String, String)>> {
        let path = dir.join(PROPERTIES);
        let mut properties = match std::fs::read(&path) {
            Ok(bytes) => load_properties(&path, &bytes).map_err(|why| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{why} (left as it is)"),
                )
            })?,
            // Only a file that isn't there at all: a link to a volume that is away reads as missing too,
            // and the rename would replace the link.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(&path)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                Properties::default()
            }
            Err(e) => {
                let why = if e.kind() == std::io::ErrorKind::NotFound {
                    "it links to a file that isn't there".to_owned()
                } else {
                    e.to_string()
                };
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("{}: {why} (left as it is)", path.display()),
                ));
            }
        };
        let written = self.vanilla();
        for (key, value) in &written {
            properties.put(key, value.clone());
        }
        let text = properties.store(
            Some("Minecraft server properties"),
            &date_string(now_millis()),
            false,
        );
        replace(&path, &text)?;
        Ok(written)
    }

    /// The level `op` gives a new operator: `op-permission-level` as the game reads it at its next start,
    /// that is `server.properties` with this configuration's keys written over it (as
    /// [`Config::write_properties`] does). 4, vanilla's default, when the keys cannot be read.
    pub fn op_permission_level(&self, dir: &Path) -> i32 {
        // This untyped key comes directly from [properties] or the file. Building all
        // server settings here could turn a credential error into a level 4 grant.
        const KEY: &str = "op-permission-level";
        if let Some(value) = self.properties.get(KEY) {
            return parse_permission_level(&property_text(value)).unwrap_or(4);
        }
        read_properties(&dir.join(PROPERTIES))
            .ok()
            .and_then(|file| file.get(KEY).and_then(parse_permission_level))
            .unwrap_or(4)
    }

    /// A key as the game reads it at its next start: `server.properties` with this configuration's keys
    /// written over it (as [`Config::write_properties`] does), so a key only the file sets counts too.
    pub fn effective_property(&self, dir: &Path, key: &str) -> Option<String> {
        let mut properties = read_properties(&dir.join(PROPERTIES)).unwrap_or_default();
        for (k, value) in self.vanilla() {
            properties.put(&k, value);
        }
        properties.get(key).map(str::to_owned)
    }

    /// A configuration from a vanilla `server.properties`: typed settings from their keys, and every other
    /// key the file sets to something other than vanilla's default under `[properties]`.
    pub fn import(source: &Properties) -> Result<Self, String> {
        let parsed = ServerProperties::new(source.clone(), &mut SystemEntropy::default())?;
        let defaults = ServerProperties::new(Properties::default(), &mut SystemEntropy::default())?;
        let mut table = toml::Table::try_from(Self::default()).map_err(|e| e.to_string())?;
        for (section, field, key) in TYPED {
            let (Some(text), Some(slot)) = (
                parsed.raw.get(key),
                table
                    .get_mut(section)
                    .and_then(|s| s.as_table_mut())
                    .and_then(|s| s.get_mut(field)),
            ) else {
                continue;
            };
            if let Some(value) = typed_value(text, slot) {
                *slot = value;
            }
        }
        let mut extra = toml::Table::new();
        let mut keys: Vec<&String> = source.map.keys().collect();
        keys.sort();
        for key in keys {
            let value = parsed.raw.get(key).unwrap_or_default();
            if TYPED.iter().any(|t| t.2 == key) || defaults.raw.get(key) == Some(value) {
                continue;
            }
            extra.insert(key.clone(), loose_value(value));
        }
        table.insert("properties".into(), toml::Value::Table(extra));
        let config: Self = table.try_into().map_err(|e| e.to_string())?;
        config.check()?;
        Ok(config)
    }
}

/// `server.toml` for a configuration: the template's comments with this configuration's values.
pub fn render(config: &Config) -> String {
    let mut doc: toml_edit::DocumentMut = TEMPLATE.parse().expect("the template parses");
    let table = toml::Table::try_from(config).expect("a configuration is a table");
    for (section, field, _) in TYPED {
        set(&mut doc, section, field, &table[section][field]);
    }
    for (key, value) in &config.properties {
        set(&mut doc, "properties", key, value);
    }
    for (section, field) in [
        ("engine", "path"),
        ("engine", "resources"),
        ("engine", "restart_on_crash"),
        ("engine", "low_memory"),
        ("engine", "parallel_tick"),
        ("launch", "before"),
        ("launch", "wrapper"),
        ("launch", "after"),
        ("launch", "env"),
        ("backups", "path"),
        ("backups", "every"),
        ("backups", "keep"),
        ("backups", "replaced_keep"),
        ("updates", "keep"),
        ("panel", "bind"),
        ("panel", "allow_public"),
        ("api", "bind"),
        ("api", "token"),
        ("api", "tls"),
        ("api", "tls_keystore"),
        ("api", "tls_keystore_password"),
        ("api", "allow_public"),
        ("transfer", "enabled"),
        ("transfer", "expect_seconds"),
        ("transfer", "max_expect_seconds"),
        ("transfer", "max_expected"),
        ("transfer", "max_freeze_seconds"),
        ("transfer", "max_hold_seconds"),
        ("transfer", "stop_wait_seconds"),
        ("discord", "enabled"),
        ("discord", "webhook"),
        ("discord", "events"),
    ] {
        set(&mut doc, section, field, &table[section][field]);
    }
    let mut text = doc.to_string();
    for section in [
        "anticheat",
        "antidupe",
        "chat_filter",
        "missing_mods",
        "prune_chunks",
        "combat",
        "biome_regions",
        "entities",
        "exploits",
        "regions",
        "mod_http",
        "proxy",
    ] {
        if let Some(settings) = table.get(section) {
            let mut only = toml::Table::new();
            only.insert(section.into(), settings.clone());
            text.push('\n');
            text.push_str(&toml::to_string(&only).expect("a section's settings are a table"));
        }
    }
    text
}

/// After the game stopped: copies into `server.toml` the keys it wrote that the game changed in
/// `server.properties` (`/whitelist on` stores `white-list`), keeping the owner's comments. Returns the keys
/// copied.
pub fn sync_back(dir: &Path, written: &[(String, String)]) -> Result<Vec<String>, String> {
    let Ok(now) = read_properties(&dir.join(PROPERTIES)) else {
        return Ok(Vec::new());
    };
    let changed: Vec<(&str, &str)> = written
        .iter()
        .filter_map(|(key, value)| {
            now.get(key)
                .filter(|v| v != value)
                .map(|v| (key.as_str(), v))
        })
        .collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let defaults = toml::Table::try_from(Config::default()).map_err(|e| e.to_string())?;
    let mut copied = Vec::new();
    for (key, value) in &changed {
        match TYPED.iter().find(|t| t.2 == *key) {
            Some((section, field, _)) => {
                if let Some(v) = typed_value(value, &defaults[*section][*field]) {
                    set(&mut doc, section, field, &v);
                    copied.push((*key).to_owned());
                }
            }
            None => {
                set(&mut doc, "properties", key, &loose_value(value));
                copied.push((*key).to_owned());
            }
        }
    }
    let updated = doc.to_string();
    Config::parse(&updated)?;
    replace(&path, &updated).map_err(|e| e.to_string())?;
    Ok(copied)
}

/// Held while `server.toml` is read, changed and written back, so two of this process's writers
/// (management clients, the API, the supervisor's [`sync_back`]) don't drop each other's change.
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Writes `text` to `path` through a new file renamed over it: a reader (or a crash) sees the old
/// file or the new one, never an empty or half-written one. An empty `server.toml` reads as every
/// default, and the next start would write those into `server.properties`. Another process (the
/// CLI's `config set`) has its own temporary file.
pub(crate) fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    replace_with(path, text, || {})
}

/// [`replace`], with `before_publish` run once per attempt between staging and publishing (a test
/// uses it to create the destination at that moment).
fn replace_with(path: &Path, text: &str, mut before_publish: impl FnMut()) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map_or_else(Default::default, |n| n.to_string_lossy());
    loop {
        let tmp = path.with_file_name(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // A target that is missing is a new file; any other failure to look at it is the caller's to
        // see, not a reason to treat the file as new.
        let old = match std::fs::metadata(path) {
            Ok(meta) => Some(meta),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // These files hold secrets (the RCON password, the management secret, the API token): with an
        // old file to keep the mode of, the temporary one is owner-only until it has that mode, so it
        // is never more readable than what it replaces. A new file gets the default mode, as vanilla's.
        #[cfg(unix)]
        if old.is_some() {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        }
        // A temporary name taken by another writer fails here, and that writer's file is left alone:
        // only a file this call created is removed below.
        let mut file = options.open(&tmp)?;
        let written = (|| {
            std::io::Write::write_all(&mut file, text.as_bytes())?;
            file.sync_all()?;
            // The old file's mode, read as late as possible and applied to the staged file's own
            // handle before it is renamed into place.
            if old.is_some() {
                match std::fs::metadata(path) {
                    Ok(meta) => file.set_permissions(meta.permissions())?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })();
        // Closed before the rename and the cleanup, as Windows may refuse either on an open file.
        drop(file);
        before_publish();
        let published = written.and_then(|()| {
            if old.is_some() {
                std::fs::rename(&tmp, path).map(|()| true)
            } else {
                publish_new(&tmp, path)
            }
        });
        if matches!(published, Ok(true)) {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp);
        published?;
        // A file appeared at the path while this one was staged (another initializer, an admin):
        // it is not clobbered with the default mode; the next attempt replaces it keeping its mode.
    }
}

/// Publishes the complete staged file at `path` only if the name is free. If a file appeared
/// there, returns `Ok(false)` and leaves `tmp` for the caller to remove.
fn publish_new(tmp: &Path, path: &Path) -> io::Result<bool> {
    let link_error = match std::fs::hard_link(tmp, path) {
        Ok(()) => {
            let _ = std::fs::remove_file(tmp);
            return Ok(true);
        }
        Err(e) => e,
    };
    if link_error.kind() == io::ErrorKind::AlreadyExists {
        return Ok(false);
    }

    // Some filesystems lack hard links. The fallback must still introduce the complete file in
    // one step, since even a briefly empty server.toml can be read as defaults.
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        windows
    ))]
    let published = rename_new(tmp, path);
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        windows
    )))]
    let published: io::Result<()> = Err(link_error);

    match published {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_new(tmp: &Path, path: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, tmp, CWD, path, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

/// FreeBSD has `renameat2` with `RENAME_NOREPLACE`, so the staged file is introduced in one step.
#[cfg(target_os = "freebsd")]
fn rename_new(tmp: &Path, path: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    };
    let (from, to) = (c(tmp)?, c(path)?);
    // SAFETY: both paths are NUL-terminated and live for the call.
    let done = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Moves between two names in the same directory, including on filesystems without hard links.
#[cfg(windows)]
fn rename_new(tmp: &Path, path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let from = windows_rename_path(tmp)?;
    let to = windows_rename_path(path)?;
    // SAFETY: both buffers are NUL-terminated and live for the call. Zero flags forbid
    // replacement and cross-volume copying.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn windows_rename_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Foundation::MAX_PATH;

    // Canonicalization can require access to every ancestor on an SMB share, even when a rename
    // in the target directory is permitted. Resolve the path lexically instead.
    let path = std::path::absolute(path)?;
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // The legacy limit counts the terminating NUL. Existing verbatim paths already bypass it.
    if wide.len() >= MAX_PATH as usize
        && let Some(Component::Prefix(prefix)) = path.components().next()
    {
        match prefix.kind() {
            Prefix::Disk(_) => drop(wide.splice(..0, r"\\?\".encode_utf16())),
            Prefix::UNC(..) => drop(wide.splice(..2, r"\\?\UNC\".encode_utf16())),
            _ => {}
        }
    }
    wide.push(0);
    Ok(wide)
}

/// A running older supervisor only accepts the loader toggle in `[properties]`.
/// Promote it once the upgraded supervisor owns the server directory.
pub fn promote_loader_toggle(dir: &Path) -> Result<(), String> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let key = "disable_vanilla_chunk_loaders";
    let Some(value) = doc
        .get_mut("properties")
        .and_then(toml_edit::Item::as_table_like_mut)
        .and_then(|props| props.remove(key))
        .and_then(|item| item.as_bool())
    else {
        return Ok(());
    };
    if doc
        .get("exploits")
        .and_then(|section| section.get(key))
        .is_none()
    {
        set(&mut doc, "exploits", key, &toml::Value::Boolean(value));
    }
    let updated = doc.to_string();
    Config::parse(&updated)?;
    replace(&path, &updated).map_err(|e| e.to_string())
}

/// Sets one typed setting in `server.toml` (`whitelist on`), keeping the owner's comments.
pub fn update(dir: &Path, section: &str, field: &str, value: toml::Value) -> Result<(), String> {
    update_all(dir, &[(section.to_owned(), field.to_owned(), value)])
}

/// Sets settings in `server.toml`, keeping the owner's comments; nothing is written unless the result is
/// a valid configuration.
pub fn update_all(dir: &Path, changes: &[(String, String, toml::Value)]) -> Result<(), String> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    for (section, field, value) in changes {
        set(&mut doc, section, field, value);
    }
    let updated = doc.to_string();
    Config::parse(&updated)?;
    replace(&path, &updated).map_err(|e| e.to_string())
}

pub fn read_properties(path: &Path) -> Result<Properties, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    load_properties(path, &bytes)
}

/// The properties file at `path`, read as `bytes`; when they don't load, an error naming the file and the
/// line of the entry that breaks it.
fn load_properties(path: &Path, bytes: &[u8]) -> Result<Properties, String> {
    Properties::load_file_locating(bytes)
        .map_err(|(e, line)| format!("{}, line {line}: {e}", path.display()))
}

/// Sets one value in a TOML document, keeping the comment after the old value. A [`ONCE_UNTYPED`] setting
/// that `[world]` doesn't hold yet moves there: its `[properties]` key goes, or the document would set it
/// twice. Set in both places already, both stay and [`Config::parse`] refuses the document.
fn set(doc: &mut toml_edit::DocumentMut, section: &str, key: &str, value: &toml::Value) {
    let in_section = doc
        .get(section)
        .and_then(toml_edit::Item::as_table_like)
        .is_some_and(|t| t.contains_key(key));
    if section == "world"
        && !in_section
        && let Some((_, untyped)) = ONCE_UNTYPED.iter().find(|(field, _)| *field == key)
        && let Some(properties) = doc
            .get_mut("properties")
            .and_then(toml_edit::Item::as_table_like_mut)
    {
        properties.remove(untyped);
    }
    // An inline section (`server = { port = 25565 }`) has no table to set into: expand
    // it to a standard table first, so the write lands (and can be reported as copied).
    if let Some(item) = doc.get_mut(section) {
        let entries = item.as_inline_table().map(|inline| {
            inline
                .iter()
                .map(|(k, v)| (k.to_owned(), v.clone()))
                .collect::<Vec<_>>()
        });
        if let Some(entries) = entries {
            let mut table = toml_edit::Table::new();
            for (k, v) in entries {
                table.insert(&k, toml_edit::Item::Value(v));
            }
            *item = toml_edit::Item::Table(table);
        }
    }
    let Some(section_table) = doc
        .entry(section)
        .or_insert_with(toml_edit::table)
        .as_table_mut()
    else {
        return;
    };
    let (table, leaf_key): (&mut dyn toml_edit::TableLike, _) = if section != "properties"
        && let Some((sub, leaf)) = key.split_once('.')
    {
        // Both normal and inline nested tables hold these settings. Editing the inline table
        // in place keeps its other keys and surrounding comment.
        let Some(subtable) = section_table
            .entry(sub)
            .or_insert_with(toml_edit::table)
            .as_table_like_mut()
        else {
            return;
        };
        (subtable, leaf)
    } else {
        (section_table, key)
    };
    // A list may contain inline tables (velocity rules), themselves holding lists.
    fn editable(value: &toml::Value) -> toml_edit::Value {
        match value {
            toml::Value::String(s) => s.as_str().into(),
            toml::Value::Integer(n) => (*n).into(),
            toml::Value::Float(f) => (*f).into(),
            toml::Value::Boolean(b) => (*b).into(),
            toml::Value::Datetime(d) => (*d).into(),
            toml::Value::Array(items) => {
                toml_edit::Value::Array(items.iter().map(editable).collect())
            }
            toml::Value::Table(fields) => toml_edit::Value::InlineTable(
                fields
                    .iter()
                    .map(|(key, value)| (key.as_str(), editable(value)))
                    .collect(),
            ),
        }
    }
    let mut new = toml_edit::Item::Value(editable(value));
    if let (Some(old), Some(v)) = (
        table.get(leaf_key).and_then(|i| i.as_value()),
        new.as_value_mut(),
    ) {
        *v.decor_mut() = old.decor().clone();
    }
    table.insert(leaf_key, new);
}

/// The first leaf under a table an unquoted dotted key made: `a`, `a.b`, `a.b.c`
/// for `a.b.c = 1`, so the hint names the whole key to quote.
fn dotted_leaf(key: &str, table: &toml::Table) -> String {
    let Some((name, value)) = table.iter().next() else {
        return key.to_owned();
    };
    let path = format!("{key}.{name}");
    match value {
        toml::Value::Table(inner) => dotted_leaf(&path, inner),
        _ => path,
    }
}

/// How a TOML value reads in server.properties.
fn property_text(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// A server.properties value as the TOML type of `like`.
fn typed_value(text: &str, like: &toml::Value) -> Option<toml::Value> {
    Some(match like {
        toml::Value::Boolean(_) => toml::Value::Boolean(text.eq_ignore_ascii_case("true")),
        toml::Value::Integer(_) => toml::Value::Integer(text.trim().parse().ok()?),
        _ => toml::Value::String(text.to_owned()),
    })
}

/// A server.properties value for `[properties]`: a boolean or a number when it reads back the same.
pub fn loose_value(text: &str) -> toml::Value {
    match text {
        "true" => toml::Value::Boolean(true),
        "false" => toml::Value::Boolean(false),
        _ => match text.parse::<i64>() {
            Ok(n) if n.to_string() == text => toml::Value::Integer(n),
            _ => toml::Value::String(text.to_owned()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(pairs: &[(&str, &str)]) -> Properties {
        let mut p = Properties::default();
        for (k, v) in pairs {
            p.put(k, (*v).to_owned());
        }
        p
    }

    /// The replacement itself runs everywhere; the mode it keeps is a Unix check.
    #[test]
    fn replace_keeps_the_mode_of_the_file_it_replaces() {
        let dir = std::env::temp_dir().join(format!("horizon-replace-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.properties");
        std::fs::write(&path, "old").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640))
            .unwrap();
        replace(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&path).unwrap().permissions()
            ) & 0o777,
            0o640
        );
        // A new file is made too, and no temporary file stays.
        replace(&dir.join("fresh.properties"), "x").unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file that appears while a new one is staged (another initializer's owner-only file) is not
    /// replaced by a default-mode file: the write retries as a replacement and keeps its mode.
    #[test]
    fn a_file_that_appears_during_a_new_write_keeps_its_mode() {
        let dir = std::env::temp_dir().join(format!("horizon-replace-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.toml");
        let mut first = true;
        replace_with(&path, "new", || {
            if std::mem::take(&mut first) {
                std::fs::write(&path, "theirs").unwrap();
                #[cfg(unix)]
                std::fs::set_permissions(
                    &path,
                    std::os::unix::fs::PermissionsExt::from_mode(0o600),
                )
                .unwrap();
            }
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&path).unwrap().permissions()
            ) & 0o777,
            0o600
        );
        // No temporary file of either attempt stays.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        windows
    ))]
    #[test]
    fn exclusive_rename_publishes_the_staged_file_without_clobbering() {
        let dir = std::env::temp_dir().join(format!("horizon-rename-new-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let staged = dir.join("staged.tmp");
        let path = dir.join(FILE);
        let first = b"[server]\nport = 25570\n";
        let second = b"[server]\nport = 25571\n";

        std::fs::write(&staged, first).unwrap();
        rename_new(&staged, &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), first);
        assert!(!staged.try_exists().unwrap());

        std::fs::write(&staged, second).unwrap();
        let error = rename_new(&staged, &path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), first);
        assert_eq!(std::fs::read(&staged).unwrap(), second);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_rename_paths_support_long_drive_and_unc_paths() {
        let suffix = format!("{}server.toml", r"directory\".repeat(30));
        for (path, expected) in [
            (r"C:\", r"\\?\C:\"),
            (r"\\server\share\", r"\\?\UNC\server\share\"),
            (r"\\?\UNC\server\share\", r"\\?\UNC\server\share\"),
        ] {
            let path = format!("{path}{suffix}");
            let expected: Vec<_> = format!("{expected}{suffix}")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            assert_eq!(windows_rename_path(Path::new(&path)).unwrap(), expected);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_publication_never_exposes_the_destination() {
        use rustix::fs::inotify;
        use std::mem::MaybeUninit;

        let dir =
            std::env::temp_dir().join(format!("horizon-publish-failure-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let watch = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
        inotify::add_watch(
            &watch,
            &dir,
            inotify::WatchFlags::CREATE | inotify::WatchFlags::MOVED_TO,
        )
        .unwrap();

        // A missing staged file forces both the hard link and the fallback to fail.
        let path = dir.join(FILE);
        let error = publish_new(&dir.join("missing.tmp"), &path).unwrap_err();
        let mut buffer = [MaybeUninit::uninit(); 256];
        let mut events = inotify::Reader::new(&watch, &mut buffer);
        let event = events.next();
        std::fs::remove_dir(&dir).unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        // A directory listing alone misses a file briefly created and then removed on error.
        assert!(
            matches!(event, Err(rustix::io::Errno::WOULDBLOCK)),
            "{event:?}"
        );
    }

    /// `server.toml` is checked as `config set` checks `backups.keep`: 0 would make the supervisor delete
    /// every automatic backup (the one it just made too), so it is refused with the same range.
    #[test]
    fn backups_keep_is_checked_as_config_set_checks_it() {
        let with = |keep: u32| {
            Config::parse(&format!(
                "[backups]
keep = {keep}
"
            ))
        };
        let err = with(0).unwrap_err();
        assert!(
            err.contains("backups.keep is 0: use 1 to 1000"),
            "got {err:?}"
        );
        assert!(with(1001).is_err());
        assert!(with(1).is_ok() && with(1000).is_ok());
        assert_eq!(Config::default().backups.keep, 12);
    }

    #[test]
    fn backups_path_defaults_for_old_files_and_must_stay_clear_of_the_world() {
        assert_eq!(Config::default().backups.path, "backups");
        // A file written before `path` existed keeps its old behavior.
        let old = Config::parse("[backups]\nevery = \"1d\"\nkeep = 2\n").unwrap();
        assert_eq!(
            (
                old.backups.path.as_str(),
                old.backups.every.as_str(),
                old.backups.keep,
                old.backups.replaced_keep,
            ),
            ("backups", "1d", 2, 0)
        );
        assert!(Config::parse("[backups]\nreplaced_keep = 1001\n").is_err());
        assert!(Config::parse("[backups]\nreplaced_keep = 1000\n").is_ok());
        let mut custom = Config::parse("[backups]\npath = \"/mnt/hdd/backups\"\n").unwrap();
        custom.backups.replaced_keep = 3;
        assert_eq!(custom.backups.path, "/mnt/hdd/backups");
        assert_eq!(Config::parse(&render(&custom)).unwrap(), custom);
        assert!(
            Config::parse("[backups]\npath = \"archive\"\n")
                .unwrap()
                .backups
                .path
                == "archive"
        );
        // A relative path that leaves the server folder is not the server's own `world`.
        assert!(Config::parse("[backups]\npath = \"../world/backups\"\n").is_ok());
        for bad in [
            "",
            " ",
            "world",
            "world/archives",
            "./world/archives",
            "x/../world/backups",
            ".horizon",
            ".horizon/restore",
        ] {
            let text = format!("[backups]\npath = {bad:?}\n");
            assert!(Config::parse(&text).is_err(), "{bad:?}");
        }
    }

    /// The game parses these as Java ints and replaces what does not fit with its default, unannounced.
    #[test]
    fn server_numbers_the_game_cannot_read_are_refused() {
        let with = |key: &str, n: u32| Config::parse(&format!("[server]\n{key} = {n}\n"));
        for key in [
            "max_players",
            "view_distance",
            "simulation_distance",
            "max_view_distance",
        ] {
            let err = with(key, 3_000_000_000).unwrap_err();
            assert!(
                err.contains(&format!("server.{key} is 3000000000")),
                "{err}"
            );
            assert!(with(key, i32::MAX as u32).is_ok());
        }
        // The game clamps these itself, so a file that worked keeps working.
        assert!(with("view_distance", 64).is_ok() && with("max_players", 5000).is_ok());
    }

    #[test]
    fn intervals() {
        let interval = |every: &str| {
            Backups {
                every: every.into(),
                ..Backups::default()
            }
            .interval()
        };
        assert_eq!(
            interval("6h").unwrap(),
            Some(std::time::Duration::from_secs(21_600))
        );
        assert_eq!(
            interval("30m").unwrap(),
            Some(std::time::Duration::from_secs(1800))
        );
        assert_eq!(interval("0").unwrap(), None);
        assert!(interval("6 hours").is_err());
        assert!(interval("6é").is_err());
        assert!(interval("é").is_err());
        assert!(interval(&format!("{}d", u64::MAX)).is_err());
    }

    /// `level-type`, `generator-settings` and `generate-structures` are typed `[world]` keys, written as the game
    /// stores them (lower-cased, the JSON compact), so its rewrite of server.properties changes nothing.
    #[test]
    fn a_new_worlds_preset_is_typed_and_written_as_the_game_stores_it() {
        let config = Config::parse(
            r#"[world]
level_type = "Minecraft:Flat"
generator_settings = '{ "layers": [ { "block": "minecraft:stone", "height": 1 } ] }'
generate_structures = false
"#,
        )
        .unwrap();
        let written = config.vanilla();
        let value = |key: &str| {
            written
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(value("level-type"), Some("minecraft:flat"));
        assert_eq!(
            value("generator-settings"),
            Some(r#"{"layers":[{"block":"minecraft:stone","height":1}]}"#)
        );
        assert_eq!(value("generate-structures"), Some("false"));
        // What the game refuses at its start is refused here.
        let err = Config::parse("[world]\ngenerator_settings = \"[1]\"\n").unwrap_err();
        assert!(err.contains("world.generator_settings"), "got {err:?}");
    }

    /// A `server.toml` from before these keys were typed sets them under `[properties]`: it still starts, with
    /// the value as the typed key's. Set in both places, the `[properties]` one is refused as for any typed key.
    /// An unquoted dotted key is a TOML table; passing it on would write the
    /// parent key with a mangled value and lose the setting.
    #[test]
    fn a_table_under_properties_is_refused_with_the_quoted_key() {
        let error = Config::parse("[properties]\nrcon.port = 30000\n").unwrap_err();
        assert!(error.contains("rcon.port"), "{error}");
        assert!(error.contains("quote"), "{error}");
        // Quoted, it is the vanilla key and reaches server.properties.
        let config = Config::parse("[properties]\n\"rcon.port\" = 30000\n").unwrap();
        assert!(
            config
                .vanilla()
                .contains(&("rcon.port".to_owned(), "30000".to_owned()))
        );
        assert!(Config::parse("[properties]\nset_name = [\"a\"]\n").is_err());
        // A deeper unquoted key names the whole leaf to quote.
        let deep = Config::parse("[properties]\na.b.c = 1\n").unwrap_err();
        assert!(deep.contains("a.b.c"), "{deep}");
        // An array on a legacy setting is refused, not adopted as `false`.
        assert!(Config::parse("[properties]\ngenerate-structures = [true]\n").is_err());
    }

    #[test]
    fn a_preset_set_under_properties_before_it_was_typed_is_taken() {
        let config = Config::parse(
            r#"[properties]
level-type = "minecraft:amplified"
generate-structures = false
spawn-protection = 0
"#,
        )
        .unwrap();
        assert_eq!(config.world.level_type, "minecraft:amplified");
        assert!(!config.world.generate_structures);
        assert_eq!(
            config.properties.keys().collect::<Vec<_>>(),
            ["spawn-protection"]
        );
        let err = Config::parse(
            r#"[world]
level_type = "minecraft:flat"
[properties]
level-type = "minecraft:amplified"
"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            "[properties] sets level-type: set world.level_type instead"
        );
    }

    /// `config set` (and the API, and `sync_back`) on a `server.toml` that sets the preset the old way, under
    /// `[properties]`: the setting moves to `[world]` with the new value, instead of the file setting it twice.
    #[test]
    fn setting_a_preset_set_under_properties_moves_it_to_world() {
        let dir = std::env::temp_dir().join(format!("horizon-server-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(FILE),
            "[properties]\nlevel-type = \"minecraft:flat\"\nspawn-protection = 0\n",
        )
        .unwrap();
        let amplified = toml::Value::String("minecraft:amplified".into());
        update(&dir, "world", "level_type", amplified).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.world.level_type, "minecraft:amplified");
        assert!(!text.contains("level-type"), "{text}");
        assert_eq!(
            config.properties.keys().collect::<Vec<_>>(),
            ["spawn-protection"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn render_keeps_the_discord_section() {
        let mut config = Config::parse(TEMPLATE).unwrap();
        config.discord.enabled = false;
        config.discord.webhook = "https://discord.com/api/webhooks/1/x".into();
        config.discord.events = vec!["chat".into(), "kick".into()];
        let rendered = render(&config);
        assert!(rendered.contains("\"kick\""), "{rendered}");
        assert_eq!(Config::parse(&rendered).unwrap(), config);
    }

    #[test]
    fn template_is_the_default() {
        assert_eq!(Config::parse(TEMPLATE).unwrap(), Config::default());
        assert_eq!(render(&Config::default()), TEMPLATE);
    }

    /// `[engine] parallel_tick` reads `true`, `false` and `"auto"`: the older two still load as they
    /// always did, and Auto is the third. It is written back the way it was read, and anything else
    /// is refused rather than silently read as off.
    #[test]
    fn parallel_tick_is_off_on_or_auto() {
        let with = |value: &str| Config::parse(&format!("[engine]\nparallel_tick = {value}\n"));
        assert_eq!(Config::default().engine.parallel_tick, ParallelTick::Off);
        assert_eq!(with("true").unwrap().engine.parallel_tick, ParallelTick::On);
        assert_eq!(
            with("false").unwrap().engine.parallel_tick,
            ParallelTick::Off
        );
        assert_eq!(
            with("\"auto\"").unwrap().engine.parallel_tick,
            ParallelTick::Auto
        );
        for (value, engine) in [
            ("true", ParallelTick::On),
            ("false", ParallelTick::Off),
            ("\"auto\"", ParallelTick::Auto),
        ] {
            let config = with(value).unwrap();
            assert_eq!(config.engine.parallel_tick, engine);
            let written = render(&config);
            assert!(
                written.contains(&format!("parallel_tick = {value}")),
                "{value} was written as:\n{written}"
            );
            assert_eq!(Config::parse(&written).unwrap(), config);
        }
        let err = with("\"sometimes\"").unwrap_err();
        assert!(
            err.contains("true, false or \"auto\""),
            "the error lists what it takes: {err:?}"
        );
        // A number is neither a boolean nor a word: refused with what it takes, not with serde's
        // "did not match any variant" alone.
        let err = with("1").unwrap_err();
        assert!(
            err.contains("true, false or \"auto\""),
            "a wrong type says what it takes too: {err:?}"
        );
    }

    /// docs/hosting.md shows `server.toml` with its defaults in the `toml` block that starts with `[server]`:
    /// that block loads, and loads as the defaults.
    #[test]
    fn the_hosting_guides_server_toml_block_is_the_default() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("docs/hosting.md");
        let docs = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let block = docs
            .split("```toml\n[server]\n")
            .nth(1)
            .and_then(|rest| rest.split("```").next())
            .expect("hosting.md has a toml block that starts with [server]");
        let shown = Config::parse(&format!("[server]\n{block}")).unwrap();
        assert_eq!(shown, Config::default());
    }

    /// `[transfer]` is off by default, passes nothing to the game then, and is checked when it is read.
    #[test]
    fn transfers_are_off_by_default_and_checked() {
        assert_eq!(Config::default().transfer.engine_arg(), None);
        let on = TEMPLATE.replace(
            "enabled = false              # true: take",
            "enabled = true               # true: take",
        );
        let config = Config::parse(&on).unwrap();
        assert_eq!(
            config.transfer.engine_arg().as_deref(),
            Some(
                "expect_seconds=10,max_expect_seconds=60,max_expected=64,max_freeze_seconds=30,max_hold_seconds=60,stop_wait_seconds=10"
            )
        );
        assert_eq!(Config::parse(&render(&config)).unwrap(), config);
        for (from, to) in [
            ("expect_seconds = 10 ", "expect_seconds = 0  "),
            ("max_expect_seconds = 60", "max_expect_seconds = 5 "),
            ("max_freeze_seconds = 30", "max_freeze_seconds = 0 "),
            ("stop_wait_seconds = 10", "stop_wait_seconds = 61"),
            ("max_freeze_seconds = 30", "max_freeze_seconds = 81"),
        ] {
            let bad = on.replace(from, to);
            assert_ne!(bad, on, "{from} is in the template");
            assert!(Config::parse(&bad).is_err(), "{to} was taken");
        }
    }

    #[test]
    fn an_old_filter_section_does_not_stop_the_start_and_is_written_back() {
        let text = format!("{TEMPLATE}\n[chat_filter]\nmute_after = 3\nwords_file = \"a.txt\"\n");
        let c = Config::parse(&text).unwrap();
        // The game still reads its word list for `text_allowed`: a rewrite keeps the section.
        let written = render(&c);
        assert!(written.contains("words_file = \"a.txt\""), "{written}");
        assert!(Config::parse(&written).is_ok());
        // The game reads that list: it stays in the server folder.
        let outside = format!(
            "{TEMPLATE}
[chat_filter]
words_file = \"../a.txt\"
"
        );
        assert!(Config::parse(&outside).is_err());
    }

    #[test]
    fn antidupe_is_opt_in_and_preserved_when_rendering_settings() {
        assert!(!Config::default().antidupe.enabled);
        let config =
            Config::parse("[antidupe]\nenabled = true\ninstance = 42\ntrack = \"all\"\n").unwrap();
        let rendered = render(&config);
        assert_eq!(Config::parse(&rendered).unwrap(), config);
        assert_eq!(
            horizon_antidupe::parse_section(&rendered).unwrap(),
            config.antidupe
        );
        assert!(Config::parse("[antidupe]\nenabled = true\nmode = \"enforce\"\n").is_err());
    }

    #[test]
    fn anticheat_is_on_unless_its_section_turns_it_off() {
        assert!(Config::default().anticheat.enabled);
        assert!(!TEMPLATE.lines().any(|l| l.trim() == "[anticheat]"));
        let text =
            format!("{TEMPLATE}\n[anticheat]\nenabled = true\n[anticheat.timer]\nrestrict = 4\n");
        let c = Config::parse(&text).unwrap();
        assert!(c.anticheat.enabled);
        assert_eq!(c.anticheat.timer.restrict, 4.0);
        let off = Config::parse(&format!("{TEMPLATE}\n[anticheat]\nenabled = false\n")).unwrap();
        assert!(!off.anticheat.enabled);
        assert_eq!(Config::parse(&render(&off)).unwrap(), off);
        // The game reads the same section from the same file.
        assert_eq!(
            horizon_anticheat::Config::from_server_toml(&text).unwrap(),
            c.anticheat
        );
        assert_eq!(Config::parse(&render(&c)).unwrap(), c);
        assert!(Config::parse("[anticheat]\nenable = true\n").is_err());
        assert!(Config::parse("[anticheat.timer]\nalert = -1\n").is_err());
    }

    #[test]
    fn mod_http_allows_nothing_unless_a_mod_has_a_table() {
        assert!(Config::default().mod_http.is_default());
        assert!(!TEMPLATE.lines().any(|l| l.starts_with("[mod_http")));
        let on = Config::parse(&format!(
            "{TEMPLATE}\n[mod_http.audit]\nhosts = [\"api.example.com\", \"[::1]:8080\"]\nlocal_hosts = [\"nas.lan\"]\ntimeout_seconds = 5\n"
        ))
        .unwrap();
        let rule = on.mod_http.rule("audit").unwrap();
        assert_eq!(rule.hosts.len(), 2);
        assert_eq!(rule.local_hosts, ["nas.lan"]);
        assert_eq!(rule.timeout_seconds, 5);
        assert_eq!(Config::parse(&render(&on)).unwrap(), on);
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.starts_with("[mod_http")), "{off}");
        for bad in [
            "[mod_http.audit]\nhost = []\n",
            "[mod_http.audit]\nhosts = [\"*.example.com\"]\n",
            "[mod_http.audit]\nlocal_hosts = [\"http://nas.lan\"]\n",
            "[mod_http.audit]\nmax_body_kib = 9000\n",
            "[mod_http.Audit]\nhosts = []\n",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_collision_cap_is_off_unless_its_section_sets_it() {
        assert_eq!(Config::default().entities.max_collisions, 0);
        assert!(!TEMPLATE.lines().any(|l| l.trim() == "[entities]"));
        let on = Config::parse(&format!("{TEMPLATE}\n[entities]\nmax_collisions = 8\n")).unwrap();
        assert_eq!(on.entities.max_collisions, 8);
        assert_eq!(Config::parse(&render(&on)).unwrap(), on);
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.trim() == "[entities]"), "{off}");
        assert!(Config::parse("[entities]\nmax_collisions = -1\n").is_err());
        assert!(Config::parse("[entities]\nmax_collision = 8\n").is_err());
    }

    #[test]
    fn dab_is_off_unless_its_section_turns_it_on() {
        assert!(!Config::default().entities.dab);
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.trim() == "[entities]"), "{off}");
        let on = Config::parse("[entities]\ndab = true\ndab_max_tick_freq = 10\n").unwrap();
        assert!(on.entities.dab);
        assert_eq!(on.entities.dab_start_distance, 12);
        assert_eq!(on.entities.dab_activation_dist_mod, 8);
        // Kept when the file is written again.
        assert_eq!(Config::parse(&render(&on)).unwrap(), on);
        assert!(Config::parse("[entities]\ndab_max_tick_freq = 0\n").is_err());
        assert!(Config::parse("[entities]\ndab_activation_dist_mod = 99\n").is_err());
        assert!(Config::parse("[entities]\ndap = true\n").is_err());
    }

    #[test]
    fn legacy_combat_is_off_unless_its_section_turns_it_on() {
        assert!(!Config::default().combat.legacy);
        assert!(!TEMPLATE.lines().any(|l| l.trim() == "[combat]"));
        let on = Config::parse(&format!("{TEMPLATE}\n[combat]\nlegacy = true\n")).unwrap();
        assert!(on.combat.legacy);
        // Kept when the file is written again, and left out while off.
        assert_eq!(Config::parse(&render(&on)).unwrap(), on);
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.trim() == "[combat]"), "{off}");
        assert!(Config::parse("[combat]\nlegacy = 1\n").is_err());
        assert!(Config::parse("[combat]\nlegcy = true\n").is_err());
    }

    #[test]
    fn a_world_name_cannot_name_another_drive() {
        for name in ["D:", "D:elsewhere", "c:world"] {
            let text = TEMPLATE.replace("name = \"world\"", &format!("name = \"{name}\""));
            assert_ne!(text, TEMPLATE);
            let refused = Config::parse(&text).unwrap_err();
            assert!(refused.contains("world.name"), "{refused}");
        }
        // Only a letter names a drive: other worlds with a colon keep their names.
        for name in ["sky: two", "1:world"] {
            let text = TEMPLATE.replace("name = \"world\"", &format!("name = \"{name}\""));
            assert_eq!(Config::parse(&text).unwrap().world.name, name);
        }
    }

    #[test]
    fn a_world_opens_without_its_mods_only_when_the_section_says_so() {
        // docs/hosting.md: the switch that lets a server open a world whose mods are gone, as the game
        // reads it. The supervisor keeps the section rather than refusing the file as unknown.
        assert!(!Config::default().missing_mods.allow);
        let set = Config::parse(&format!("{TEMPLATE}\n[missing_mods]\nallow = true\n")).unwrap();
        assert!(set.missing_mods.allow);
        // Kept when the file is written again, and left out while default.
        assert_eq!(Config::parse(&render(&set)).unwrap(), set);
        assert_eq!(
            Config::parse(&format!("{TEMPLATE}\n[missing_mods]\nallow = false\n"))
                .unwrap()
                .missing_mods,
            Config::default().missing_mods
        );
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.trim() == "[missing_mods]"), "{off}");
        assert!(Config::parse("[missing_mods]\nalow = true\n").is_err());
    }

    #[test]
    fn biome_regions_refuse_missing_mods_unless_their_section_says() {
        assert_eq!(
            Config::default().biome_regions.missing,
            MissingRegions::Refuse
        );
        assert!(!Config::default().biome_regions.adopt_installed);
        let set = Config::parse(&format!(
            "{TEMPLATE}\n[biome_regions]\nmissing = \"vanilla\"\nadopt_installed = true\n"
        ))
        .unwrap();
        assert_eq!(set.biome_regions.missing, MissingRegions::Vanilla);
        assert!(set.biome_regions.adopt_installed);
        // Kept when the file is written again, and left out while default.
        assert_eq!(Config::parse(&render(&set)).unwrap(), set);
        let off = render(&Config::default());
        assert!(!off.lines().any(|l| l.trim() == "[biome_regions]"), "{off}");
        assert!(Config::parse("[biome_regions]\nmissing = \"skip\"\n").is_err());
    }

    #[test]
    fn villager_lobotomize_is_off_unless_its_section_turns_it_on() {
        let off = Config::default().entities;
        assert!(!off.villager_lobotomize);
        assert_eq!(off.villager_lobotomize_check_interval, 100);
        assert!(!TEMPLATE.lines().any(|l| l.trim() == "[entities]"));
        let on = Config::parse(&format!(
            "{TEMPLATE}\n[entities]\nvillager_lobotomize = true\nvillager_lobotomize_check_interval = 40\n"
        ))
        .unwrap();
        assert!(on.entities.villager_lobotomize);
        assert_eq!(on.entities.villager_lobotomize_check_interval, 40);
        // Kept when the file is written again, and left out while off.
        assert_eq!(Config::parse(&render(&on)).unwrap(), on);
        let text = render(&Config::default());
        assert!(!text.lines().any(|l| l.trim() == "[entities]"), "{text}");
        assert!(Config::parse("[entities]\nvillager_lobotomize = 1\n").is_err());
        assert!(Config::parse("[entities]\nvillager_lobotomise = true\n").is_err());
        assert!(Config::parse("[entities]\nvillager_lobotomize_check_interval = 0\n").is_err());
    }

    #[test]
    fn upgrading_the_supervisor_moves_a_loader_property_once_and_respects_an_explicit_setting() {
        let dir =
            std::env::temp_dir().join(format!("horizon-loader-toggle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let key = "disable_vanilla_chunk_loaders";
        for (explicit, expected) in [
            ("", true),
            ("[exploits]\ndisable_vanilla_chunk_loaders = false", false),
        ] {
            let text = format!("[properties]\n{key} = true\nother = 1 # keep\n{explicit}\n");
            std::fs::write(&path, text).unwrap();
            promote_loader_toggle(&dir).unwrap();
            let config = Config::load(&dir).unwrap();
            assert_eq!(config.exploits.disable_vanilla_chunk_loaders, expected);
            assert!(!config.properties.contains_key(key));
            let updated = std::fs::read_to_string(&path).unwrap();
            assert!(updated.contains("other = 1 # keep"));
            promote_loader_toggle(&dir).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exploits_toggles_default_to_vanilla_and_round_trip() {
        let def = Config::default().exploits;
        assert!(def.is_default());
        assert!(!def.disable_rail_duplication);
        assert!(!def.disable_carpet_duplication);
        assert!(!def.disable_gravity_block_duplication);
        assert!(!def.disable_tnt_duplication);
        assert!(!def.disable_vanilla_chunk_loaders);
        assert!(!TEMPLATE.lines().any(|l| l.trim() == "[exploits]"));
        let rendered_default = render(&Config::default());
        assert!(
            !rendered_default.lines().any(|l| l.trim() == "[exploits]"),
            "{rendered_default}"
        );
        let smp = Config::parse(&format!(
            "{TEMPLATE}\n[exploits]\ndisable_rail_duplication = true\ndisable_carpet_duplication = true\ndisable_gravity_block_duplication = true\ndisable_tnt_duplication = true\ndisable_vanilla_chunk_loaders = true\n"
        ))
        .unwrap();
        assert!(!smp.exploits.is_default());
        assert!(smp.exploits.disable_rail_duplication);
        assert!(smp.exploits.disable_carpet_duplication);
        assert!(smp.exploits.disable_gravity_block_duplication);
        assert!(smp.exploits.disable_tnt_duplication);
        assert!(smp.exploits.disable_vanilla_chunk_loaders);
        assert_eq!(Config::parse(&render(&smp)).unwrap(), smp);
        // Partial section keeps omitted toggles at vanilla false.
        let partial = Config::parse("[exploits]\ndisable_rail_duplication = true\n").unwrap();
        assert!(partial.exploits.disable_rail_duplication);
        assert!(!partial.exploits.disable_carpet_duplication);
        assert!(!partial.exploits.disable_gravity_block_duplication);
        assert!(!partial.exploits.disable_tnt_duplication);
        assert!(!partial.exploits.disable_vanilla_chunk_loaders);
        // Unknown keys and wrong types are refused.
        assert!(Config::parse("[exploits]\ndisable_vanilla_chunk_loaders = 0\n").is_err());
        assert!(Config::parse("[exploits]\ndisable_rail_duplication = 0\n").is_err());
        assert!(Config::parse("[exploits]\ndisable_unknown_duplication = true\n").is_err());
    }

    #[test]
    fn spawn_limits_and_despawn_ranges_are_vanilla_when_omitted_and_validated() {
        let def = Config::default().entities;
        assert!(def.spawn_limits.is_default());
        assert_eq!(def.despawn_range_hard, None);
        assert_eq!(def.despawn_range_soft, None);
        let rendered_default = render(&Config::default());
        assert!(
            !rendered_default.lines().any(|l| l.trim() == "[entities]"),
            "{rendered_default}"
        );

        let tuned = Config::parse(&format!(
            "{TEMPLATE}\n[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 28\n\
             [entities.spawn_limits]\nmonster = 35\nambient = 0\nwater_ambient = 5\n"
        ))
        .unwrap();
        assert_eq!(tuned.entities.despawn_range_hard, Some(80));
        assert_eq!(tuned.entities.despawn_range_soft, Some(28));
        assert_eq!(tuned.entities.spawn_limits.monster, Some(35));
        assert_eq!(tuned.entities.spawn_limits.ambient, Some(0));
        assert_eq!(tuned.entities.spawn_limits.water_ambient, Some(5));
        assert_eq!(tuned.entities.spawn_limits.creature, None);
        assert_eq!(tuned.entities.spawn_limits.axolotls, None);
        assert_eq!(tuned.entities.spawn_limits.underground_water_creature, None);
        assert_eq!(tuned.entities.spawn_limits.water_creature, None);
        // Roundtrips through render without dropping or inventing keys.
        assert_eq!(Config::parse(&render(&tuned)).unwrap(), tuned);

        // Partial despawn overrides validate against vanilla's remaining bound (32 / 128).
        let hard_only = Config::parse("[entities]\ndespawn_range_hard = 80\n").unwrap();
        assert_eq!(hard_only.entities.despawn_range_hard, Some(80));
        assert_eq!(hard_only.entities.despawn_range_soft, None);
        let soft_only = Config::parse("[entities]\ndespawn_range_soft = 24\n").unwrap();
        assert_eq!(soft_only.entities.despawn_range_soft, Some(24));
        assert_eq!(soft_only.entities.despawn_range_hard, None);

        for bad in [
            "[entities.spawn_limits]\nmonster = -1\n",
            "[entities.spawn_limits]\nmonster = 10001\n",
            "[entities.spawn_limits]\nmonsters = 35\n",
            "[entities.spawn_limits]\nmonster = \"35\"\n",
            "[entities]\ndespawn_range_hard = 0\n",
            "[entities]\ndespawn_range_soft = 0\n",
            "[entities]\ndespawn_range_hard = 129\n",
            "[entities]\ndespawn_range_hard = 32\n", // default soft is 32, so soft >= hard
            "[entities]\ndespawn_range_soft = 128\n", // default hard is 128, so soft >= hard
            "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 80\n",
            "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 90\n",
            "[entities]\ndespawn_range_hard = -10\n",
            "[entities]\ndespawn_range = 80\n",
        ] {
            assert!(Config::parse(bad).is_err(), "expected error for:\n{bad}");
        }
    }

    #[test]
    fn defaults_are_vanilla() {
        // Every typed default is what vanilla 26.4 writes for a missing key.
        let vanilla =
            ServerProperties::new(Properties::default(), &mut SystemEntropy::default()).unwrap();
        for (key, value) in Config::default().vanilla() {
            // Horizon's own, which vanilla doesn't have: their defaults behave as vanilla does
            // (the far ring off, operators told of each other's commands, other releases turned away,
            // and caps on viewed areas, which only a mod asks for).
            if key.starts_with("horizon-") {
                let vanilla_like = match key.as_str() {
                    "horizon-admin-feedback-to-ops" => "true",
                    "horizon-accept-older-clients" => "false",
                    "horizon-max-viewed-loaded-chunks" => "2048",
                    "horizon-max-viewed-ticking-chunks" => "441",
                    "horizon-max-viewed-loaded-chunks-per-level" => "16384",
                    "horizon-max-viewed-ticking-chunks-per-level" => "3528",
                    _ => "0",
                };
                assert_eq!(value, vanilla_like, "{key}");
                continue;
            }
            assert_eq!(vanilla.raw.get(&key), Some(value.as_str()), "{key}");
        }
    }

    #[test]
    fn import_keeps_what_differs() {
        let source = properties(&[
            ("motd", "Hello"),
            ("server-port", "25600"),
            ("white-list", "false"),
            ("gamemode", "1"),
            ("level-seed", "12345"),
            ("spawn-protection", "0"),
            ("allow-flight", "false"),
            ("rate-limit", "10"),
        ]);
        let c = Config::import(&source).unwrap();
        assert_eq!(c.server.motd, "Hello");
        assert_eq!(c.server.port, 25600);
        assert!(!c.server.whitelist);
        assert_eq!(c.world.game_mode, "creative");
        assert_eq!(c.world.seed, "12345");
        // allow-flight=false is vanilla's default: dropped.
        assert_eq!(
            c.properties,
            BTreeMap::from([
                ("rate-limit".to_owned(), toml::Value::Integer(10)),
                ("spawn-protection".to_owned(), toml::Value::Integer(0)),
            ])
        );
        let text = render(&c);
        assert!(text.contains("spawn-protection = 0"), "{text}");
        assert!(text.contains("port = 25600"), "{text}");
        assert_eq!(Config::parse(&text).unwrap(), c);
    }

    #[test]
    fn the_panel_stays_private() {
        let panel = |bind: &str, allow_public| Panel {
            bind: bind.into(),
            allow_public,
        };
        assert!(panel("127.0.0.1:8130", false).address().unwrap().is_some());
        assert!(panel("[::1]:8130", false).address().unwrap().is_some());
        assert!(
            panel("100.101.102.103:8130", false)
                .address()
                .unwrap()
                .is_some()
        );
        assert!(
            panel("[fd7a:115c:a1e0::1]:8130", false)
                .address()
                .unwrap()
                .is_some()
        );
        assert_eq!(panel("", false).address().unwrap(), None);
        assert!(panel("0.0.0.0:8130", false).address().is_err());
        assert!(panel("100.128.0.1:8130", false).address().is_err());
        assert!(panel("192.168.1.2:8130", false).address().is_err());
        // Plain HTTP has no public-bind override: allow_public no longer opens anything, for panel or API.
        assert!(panel("192.168.1.2:8130", true).address().is_err());
        assert!(panel("0.0.0.0:8130", true).address().is_err());
        let error = panel("0.0.0.0:8130", true).address().unwrap_err();
        assert!(error.contains("plain HTTP"), "{error}");
        assert!(error.contains("Tailscale"), "{error}");
        assert!(panel("localhost", false).address().is_err());

        let api = |bind: &str, tls, allow_public| Api {
            bind: bind.into(),
            token: String::new(),
            tls,
            tls_keystore: String::new(),
            tls_keystore_password: String::new(),
            allow_public,
        };
        assert!(api("127.0.0.1:8131", false, false).address().is_ok());
        assert!(api("100.101.102.103:8131", false, true).address().is_ok());
        assert!(api("0.0.0.0:8131", false, true).address().is_err());
        assert!(api("192.168.1.2:8131", false, true).address().is_err());
        assert!(api("[::]:8131", false, true).address().is_err());
        let error = api("0.0.0.0:8131", false, true).address().unwrap_err();
        assert!(error.contains("tls = true"), "{error}");
        assert!(api("0.0.0.0:8131", true, false).address().is_ok());
        assert!(api("192.168.1.2:8131", true, false).address().is_ok());
        assert!(api("[::]:8131", true, false).address().is_ok());
        assert!(api("203.0.113.10:8131", true, false).address().is_ok());
    }

    #[test]
    fn seed_may_be_a_number() {
        let c = Config::parse("[world]\nseed = -42\n").unwrap();
        assert_eq!(c.world.seed, "-42");
    }

    #[test]
    fn rejects_mistakes() {
        assert!(Config::parse("[world]\ngame_mode = \"creatve\"\n").is_err());
        assert!(Config::parse("[server]\nprot = 1\n").is_err());
        assert!(Config::parse("[properties]\nmotd = \"x\"\n").is_err());
        assert!(Config::parse("[world]\nname = \"../x\"\n").is_err());
        for folder in [".", "..", "backups", "logs", ".horizon"] {
            let text = format!("[world]\nname = \"{folder}\"\n");
            assert!(Config::parse(&text).is_err(), "{folder}");
        }
    }

    #[test]
    fn an_inline_section_syncs_back_instead_of_reporting_unwritten() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-config-inline-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), "server = { port = 25565 }\n").unwrap();
        std::fs::write(dir.join(PROPERTIES), "server-port=25566\n").unwrap();
        let copied = sync_back(&dir, &[("server-port".into(), "25565".into())]).unwrap();
        assert_eq!(copied, ["server-port"]);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(Config::parse(&text).unwrap().server.port, 25566, "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn settings_changed_at_once_are_all_kept() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-at-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), TEMPLATE).unwrap();
        // Eight writers at once, as eight management clients each setting another key.
        std::thread::scope(|scope| {
            for n in 0..8i64 {
                let dir = &dir;
                scope.spawn(move || {
                    update(
                        dir,
                        "properties",
                        &format!("horizon-test-{n}"),
                        toml::Value::Integer(n),
                    )
                    .unwrap()
                });
            }
        });
        let c = Config::load(&dir).unwrap();
        for n in 0..8i64 {
            assert_eq!(
                c.properties.get(&format!("horizon-test-{n}")),
                Some(&toml::Value::Integer(n)),
                "horizon-test-{n} kept"
            );
        }
        // No temporary file is left beside it.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(FILE)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_properties_and_syncs_back() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = Config::default();
        c.properties
            .insert("spawn-protection".into(), toml::Value::Integer(0));
        std::fs::write(dir.join(FILE), render(&c)).unwrap();
        std::fs::write(dir.join(PROPERTIES), "rcon.port=25576\nmotd=old\n").unwrap();
        let written = c.write_properties(&dir).unwrap();
        let p = read_properties(&dir.join(PROPERTIES)).unwrap();
        assert_eq!(p.get("motd"), Some("A Minecraft Server"));
        assert_eq!(p.get("rcon.port"), Some("25576"), "other keys are kept");
        assert_eq!(p.get("spawn-protection"), Some("0"));
        // The game turns the whitelist off and changes spawn protection.
        let mut p = p;
        p.put("white-list", "false".into());
        p.put("spawn-protection", "4".into());
        std::fs::write(dir.join(PROPERTIES), p.store(None, "date", false)).unwrap();
        let mut changed = sync_back(&dir, &written).unwrap();
        changed.sort();
        assert_eq!(changed, ["spawn-protection", "white-list"]);
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(
            text.contains("whitelist = false             # only whitelisted"),
            "the comment stays: {text}"
        );
        let back = Config::parse(&text).unwrap();
        assert!(!back.server.whitelist);
        // A typed value the game wrote that does not parse is dropped, not reported copied.
        let mut p = read_properties(&dir.join(PROPERTIES)).unwrap();
        p.put("server-port", "abc".into());
        std::fs::write(dir.join(PROPERTIES), p.store(None, "date", false)).unwrap();
        let dropped = sync_back(&dir, &[("server-port".into(), "25565".into())]).unwrap();
        assert!(dropped.is_empty(), "{dropped:?}");
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(Config::parse(&text).unwrap().server.port, 25565);
        assert_eq!(back.properties["spawn-protection"], toml::Value::Integer(4));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_proxy_is_off_by_default_and_moves_the_game_behind_it_when_on() {
        let config = Config::default();
        assert!(!config.proxy.enabled);
        let key = |c: &Config, k: &str| c.vanilla().into_iter().find(|(key, _)| key == k);
        // Off, the game keeps the owner's port and online mode.
        assert_eq!(key(&config, "server-port").unwrap().1, "25565");
        assert_eq!(key(&config, "online-mode").unwrap().1, "true");

        let on = Config::parse("[proxy]\nenabled = true\ngame_port = 25999\n").unwrap();
        assert!(on.proxy.enabled);
        assert_eq!(key(&on, "server-port").unwrap().1, "25999");
        assert_eq!(key(&on, "server-ip").unwrap().1, "127.0.0.1");
        // The proxy signs players in: the game trusts what it forwards.
        assert_eq!(key(&on, "online-mode").unwrap().1, "false");
        // The owner's own port is where the proxy listens, and the file keeps it.
        assert_eq!(on.server.port, 25565);
        assert!(render(&on).contains("[proxy]"));
        assert!(!render(&config).contains("[proxy]"));
    }

    #[test]
    fn the_games_port_behind_the_proxy_is_not_the_public_one() {
        let err = Config::parse("[proxy]\nenabled = true\ngame_port = 25565\n").unwrap_err();
        assert!(err.contains("proxy.game_port"), "{err}");
        assert!(Config::parse("[proxy]\nunknown = 1\n").is_err());
    }
    /// One bad escape in an owner's server.properties: the start refuses with the file and line instead of
    /// writing server.toml's keys over a file that lost every other key (the game refuses the file too).
    #[test]
    fn a_malformed_server_properties_is_left_as_it_is() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-config-malformed-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let owner = "#Minecraft server properties\nrcon.port=25576\nlevel-name=castle\nmotd=caf\\uZZZZ\nview-distance=16\n";
        std::fs::write(dir.join(PROPERTIES), owner).unwrap();
        let e = Config::default().write_properties(&dir).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
        let e = e.to_string();
        assert!(e.contains(PROPERTIES) && e.contains("line 4"), "{e}");
        assert_eq!(
            std::fs::read_to_string(dir.join(PROPERTIES)).unwrap(),
            owner
        );
        // The line is counted as the properties reader counts lines.
        for (text, line) in [
            ("motd=ok\rbad=\\uZZZZ\r", 2),
            ("motd=ok\r\nbad=\\uZZZZ\r\n", 2),
            ("motd=\\u12\\\n34\nbad=\\uZZZZ\n", 3),
        ] {
            std::fs::write(dir.join(PROPERTIES), text).unwrap();
            let e = Config::default().write_properties(&dir).unwrap_err();
            assert!(
                e.to_string().contains(&format!("line {line}:")),
                "{text:?}: {e}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A server.properties that exists but can't be read is not replaced either; only a missing one is
    /// written from server.toml alone.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_server_properties_is_left_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-config-unreadable-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(PROPERTIES);
        let owner = "rcon.port=25576\nlevel-name=castle\n";
        std::fs::write(&path, owner).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway: nothing to check there.
        if std::fs::read(&path).is_err() {
            let e = Config::default().write_properties(&dir).unwrap_err();
            assert!(e.to_string().contains(PROPERTIES), "{e}");
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), owner);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A server.properties linked to a volume that isn't mounted reads as missing, but it is the owner's
    /// file: the link is kept, not replaced by a file of server.toml's keys.
    #[cfg(unix)]
    #[test]
    fn a_server_properties_link_to_a_missing_file_is_left_as_it_is() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-config-dangling-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(PROPERTIES);
        let target = dir.join("away").join(PROPERTIES);
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let e = Config::default().write_properties(&dir).unwrap_err();
        assert!(e.to_string().contains(PROPERTIES), "{e}");
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A key only `server.properties` sets reaches whoever asks as the game would read it, and server.toml
    /// wins where both set it.
    #[test]
    fn an_effective_property_includes_keys_only_the_file_sets() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-effective-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(PROPERTIES),
            "enable-status=false\nnetwork-compression-threshold=64\n",
        )
        .unwrap();
        let config = Config::parse("[properties]\nnetwork-compression-threshold = 512\n").unwrap();
        assert_eq!(
            config.effective_property(&dir, "enable-status").as_deref(),
            Some("false")
        );
        assert_eq!(
            config
                .effective_property(&dir, "network-compression-threshold")
                .as_deref(),
            Some("512")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unrelated_settings_error_cannot_raise_the_operator_level() {
        let mut config = Config::parse("[properties]\nop-permission-level = 1\n").unwrap();
        // Make full ServerProperties construction fail deterministically without
        // changing the system random source. Only the operator setting matters here.
        config.world.generator_settings = "[]".into();
        let dir = std::env::temp_dir().join(format!("horizon-op-level-{}", std::process::id()));
        assert_eq!(config.op_permission_level(&dir), 1);
    }

    #[test]
    fn written_files_stay_in_the_server_folder() {
        for bad in [
            "/home/mc/.bashrc",
            "../outside.log",
            "logs/../../x",
            "logs\\..\\..\\x",
            "C:x.log",
            "C:\\Users\\mc\\x.log",
        ] {
            let mut c = Config::default();
            c.anticheat.log = bad.into();
            let e = c.check().unwrap_err();
            assert!(e.contains("inside the server folder"), "{bad:?}: {e}");
        }
        let mut c = Config::default();
        c.anticheat.log = "logs/anticheat.log".into();
        c.check().unwrap();
    }

    #[test]
    fn virtual_operator_section_is_opt_in_and_validated() {
        let default = Config::parse("").unwrap();
        assert!(!default.virtual_operator.enabled);
        assert!(
            !toml::to_string(&default)
                .unwrap()
                .contains("virtual_operator")
        );

        let enabled = Config::parse(
            "[virtual_operator]\nenabled = true\nname = \"OpsBot\"\nlog_capacity = 128\n",
        )
        .unwrap();
        assert!(enabled.virtual_operator.enabled);
        assert_eq!(enabled.virtual_operator.name, "OpsBot");
        assert_eq!(enabled.virtual_operator.log_capacity, 128);
        enabled.check().unwrap();

        assert!(
            Config::parse("[virtual_operator]\nenabled = true\nname = \"bad name\"\n").is_err()
        );

        assert!(Config::parse("[virtual_operator]\nunknown_key = true\n").is_err());
    }
}
