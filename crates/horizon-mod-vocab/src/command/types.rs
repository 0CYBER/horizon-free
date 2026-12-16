//! Commands and their authority.

use crate::permission::PermissionNode;

/// Literal words use ASCII letters, digits, `_` and `-`, matched with their case as Brigadier's
/// (`cu callItemClear`). Only the first word may additionally begin with one `/`: register
/// `/set <x:word>` and type `//set stone` in chat.
/// The command's literals retain `/set`. A slash alone, repeated leading slashes and
/// slashes in later literal words are refused.
///
/// A command a native mod adds, as one usage: words, then arguments
/// `<name:kind>`, optional ones last in brackets `[name:kind]`:
/// `pay <player:player> <amount:integer>`, `balance [player:player]`,
/// `eco give <player:player> <amount:integer>`. Kinds: `word`, `text` (the
/// rest of the line, last), `integer`, `number`, `boolean`, `player`, `players`,
/// `entity`, `entities`, `item`, `block_pos`, `vec3` (a point, `Vec3Argument.vec3()`; delivered
/// as `Vec3`), `vec3_uncentered` (`Vec3Argument.vec3(false)`; delivered as `Vec3`), `vec2` (a
/// two-axis point, `Vec2Argument.vec2()`; delivered as `Vec2`), `vec2_uncentered`
/// (`Vec2Argument.vec2(false)`; delivered as `Vec2`), `id` (a free `namespace:path` identifier, delivered as that canonical string),
/// `mod_id` (a loaded package id, delivered as a
/// string), `resource:<registry>` (an id that registry holds, delivered as `Id`:
/// `<kind:resource:minecraft:entity_type>`), `resource_or_tag:<registry>` (an id or `#tag` of
/// that registry, delivered as `ResourceOrTag { tag, id }`:
/// `<biome:resource_or_tag:minecraft:worldgen/biome>`), or a command argument type a mod registered with
/// `Registrar::register_command_argument`, named by its namespaced id:
/// `machine use <machine:mymod:machine>`. Usages of one command share their
/// words; the server merges them into one tree. Each executable usage keeps its own level:
/// a public `foo bar` lets everyone traverse `foo`, but does not make an
/// operator-only `foo` executable. Optional arguments also allow execution at
/// their preceding prefixes, at that usage's level.
///
/// Side: server. Selector arguments use vanilla's source position, permissions,
/// cardinality and selection order; `player`/`entity` require one result and
/// `players`/`entities` require a nonempty result. Unresolvable entity handles are
/// omitted; lists have no extra cap beyond the wire frame limits.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct Command {
    /// The usage.
    pub usage: String,
    /// The operator level a player needs to run this usage (0: everyone).
    /// Shared prefixes stay visible when needed to reach a lower-level usage.
    pub level: u8,
    /// The plain text a player below the whole command's level is answered with, instead of
    /// vanilla's unknown command. `None` keeps vanilla's answer.
    pub denied: Option<String>,
    /// Other root words that run this usage's command (`Command::alias`): each is registered as
    /// a usage of its own, the same words after the root.
    pub aliases: Vec<String>,
    /// Whether the line is secret (`Command::secret_input`): the server never echoes it into its
    /// log.
    pub secret: bool,
}

impl Command {
    /// A usage every player may run.
    pub fn new(usage: &str) -> Self {
        Self {
            usage: usage.to_owned(),
            level: 0,
            denied: None,
            aliases: Vec::new(),
            secret: false,
        }
    }
    /// The same, for operators of `level` and above.
    pub fn op(usage: &str, level: u8) -> Self {
        Self {
            usage: usage.to_owned(),
            level: level.min(4),
            denied: None,
            aliases: Vec::new(),
            secret: false,
        }
    }
    /// The same usage, answering a player below the command's lowest usage level with `text` (plain,
    /// unstyled), as Paper's `messages.no-permission` answers a command it refuses. A player who
    /// may run some usage of the command, but not this one, gets vanilla's answer. Only the first
    /// usage of a command that sets a text answers for it.
    pub fn denied_message(mut self, text: &str) -> Self {
        self.denied = Some(text.to_owned());
        self
    }
    /// The same usage also under the root word `name` (Bukkit's `plugin.yml` `aliases`): the
    /// server registers it as a usage of its own with the same words after the root, so it runs,
    /// completes and is listed as any root is, and `Commands::command_info` names it among the
    /// command's aliases. The same literal rules as a root word apply. An alias that vanilla,
    /// another mod's command or a usage of this command already uses is left out, and a
    /// warning is logged. Aliases of one usage of a root count for the whole root.
    pub fn alias(mut self, name: &str) -> Self {
        self.aliases.push(name.to_owned());
        self
    }
    /// Marks the arguments of this usage as secret input (an API key, a password): the server
    /// never writes the typed line into its log. A console, remote console or control line
    /// of a root that has such a usage that fails does not echo its text (vanilla prints the
    /// line up to the error); the failure is logged without it. What a mod's own
    /// reply or log call writes is the mod's to keep clean. A player's command and chat reach the
    /// mods (`player_command`, `server_chat`) before anything logs them.
    pub fn secret_input(mut self) -> Self {
        self.secret = true;
        self
    }
    /// This usage asking a Boolean permission node instead of its level when a custom permission
    /// handler is selected. Register the result with `register_node_commands`; `register_commands`
    /// takes only plain [`Command`]s, so a mod built for API 0.2 keeps its payload. See
    /// [`NodeCommand`]. Side: server.
    pub fn with_node(self, node: &PermissionNode) -> NodeCommand {
        NodeCommand {
            command: self,
            node: node.clone(),
        }
    }
}

/// A [`Command`] usage whose permission is a Boolean permission node, pushed by
/// `register_node_commands` beside the plain commands of `register_commands`.
///
/// The selected permission handler's answer for `node` decides which players see and run the
/// usage, the built-in handler's included, and a handler error refuses the command without
/// falling back to the level. `command.level` is what a source with no player must meet.
/// A node that is not Boolean refuses the usage. Side: server.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct NodeCommand {
    /// The usage, and the operator level a source with no player must have to run it.
    pub command: Command,
    /// The Boolean permission node this usage asks.
    pub node: PermissionNode,
}

/// Which `Game` observes the phase; a mirror `Game` never fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Authority {
    /// A single-player game with no server thread; does not fire.
    LocalAuthoritative,
    /// The server thread of a single-player or LAN world.
    IntegratedServer,
    /// A dedicated server.
    DedicatedServer,
    /// A client of someone else's server; does not fire.
    RemoteClient,
}

/// `PermissionLevel`: how much a player may do, as `op-permission-level` and
/// the operator list name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PermissionLevel {
    /// 0: every player.
    All,
    /// 1: moderators.
    Moderators,
    /// 2: game masters.
    Gamemasters,
    /// 3: admins.
    Admins,
    /// 4: owners.
    Owners,
}

impl PermissionLevel {
    /// The level a list entry's number names; out of range keeps to 0 or 4.
    pub fn from_level(level: i32) -> Self {
        match level {
            i32::MIN..=0 => Self::All,
            1 => Self::Moderators,
            2 => Self::Gamemasters,
            3 => Self::Admins,
            _ => Self::Owners,
        }
    }
    /// The level as the list stores it, 0 to 4.
    pub fn level(self) -> u8 {
        self as u8
    }
}
