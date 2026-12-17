//! Parsed native command input and the source that executes it.

use crate::{DimensionKey, EntityRef, Identifier, ItemStack, LevelRef, PermissionLevel, PlayerRef};
use horizon_core::nbt::Compound;

/// The origin of a registered mod command, independent of `execute as`'s executor.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CommandSource {
    /// A player's command; their state is swapped in for the listener.
    Player {
        /// The player who submitted the command.
        player: PlayerRef,
        /// The execution permission, including function overrides.
        permission: PermissionLevel,
    },
    /// The dedicated server console or RCON.
    Console {
        /// The execution permission.
        permission: PermissionLevel,
    },
    /// A command block, including when `execute` moves its execution position.
    CommandBlock {
        /// The block's position, not the execution position.
        position: [i32; 3],
        /// The block's dimension.
        level: DimensionKey,
        /// The execution permission.
        permission: PermissionLevel,
    },
    /// A command-block minecart.
    CommandBlockMinecart {
        /// The minecart that submitted the command.
        entity: EntityRef,
        /// The execution permission.
        permission: PermissionLevel,
    },
    /// The innermost executing function; feedback still follows its caller.
    Function {
        /// The function's namespaced identifier.
        id: Identifier,
        /// The function's execution permission.
        permission: PermissionLevel,
    },
}

impl CommandSource {
    /// The effective permission checked before parsing and argument resolution.
    pub fn permission(&self) -> PermissionLevel {
        match self {
            Self::Player { permission, .. }
            | Self::Console { permission }
            | Self::CommandBlock { permission, .. }
            | Self::CommandBlockMinecart { permission, .. }
            | Self::Function { permission, .. } => *permission,
        }
    }
}

/// One validated native command argument, resolved against its command source.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum CommandArgumentValue {
    /// A `word`, `string` (quotable phrase), or greedy `text` argument, as the dispatcher parsed it.
    String(String),
    /// A signed `integer` argument.
    Integer(i32),
    /// A signed 64-bit `long` argument.
    Long(i64),
    /// A finite double-precision `number` argument.
    Number(f64),
    /// A `boolean` argument.
    Boolean(bool),
    /// The single online player selected by a `player` argument. Side: server.
    Player(PlayerRef),
    /// The single handled entity selected by an `entity` argument. Side: server.
    /// Unresolvable handles are refused, not delivered.
    Entity(EntityRef),
    /// Handled entities selected by `entities`, in selector order. Side: server.
    ///
    /// Entities without a resolvable handle are omitted; an empty result refuses the
    /// command. Lists have no additional cap beyond the wire frame limits.
    /// Dragon parts are not selector members. Leash knots, item frames,
    /// paintings and tridents are delivered when their residency handle resolves;
    /// temporarily held-out and removed entities are omitted.
    Entities(Vec<EntityRef>),
    /// Online players selected by `players`, in selector order. Side: server.
    /// Nonempty, with no additional cap beyond the wire frame limits.
    Players(Vec<PlayerRef>),
    /// An `item` argument with its components applied and a count of one.
    Item(ItemStack),
    /// A `block_pos` argument resolved from world, relative or local coordinates.
    /// Resolution does not load chunks or require the block to be loaded.
    BlockPos([i32; 3]),
    /// A `vec3` or `vec3_uncentered` argument resolved against the source: `~` and `^` offsets
    /// applied to its position and rotation. `vec3` centres whole `x` and `z` on their block
    /// (`5` is `5.5`); `vec3_uncentered` keeps them as written. Resolution does not load chunks.
    Vec3([f64; 3]),
    /// A `column_pos` argument: a block `x z`, `~` resolved against the source's block and
    /// floored.
    ColumnPos([i32; 2]),
    /// A `rotation` argument as yaw and pitch in degrees, `~` resolved against the source's
    /// rotation, as `entity_rotation` returns them.
    Rotation([f32; 2]),
    /// A `dimension` argument: the level of a dimension the world has loaded. An unknown one is
    /// refused with `argument.dimension.invalid`. Side: server.
    Dimension(LevelRef),
    /// An `nbt` argument: a compound tag written as SNBT.
    Nbt(Compound),
    /// A custom argument type's canonical value: the registered type's id
    /// (`mymod:machine`) and what its parser returned for the typed text.
    Custom {
        /// The id of the registered `CommandArgumentType`.
        kind: String,
        /// The value `CommandArgumentType::parse` returned.
        value: String,
    },
    /// A `resource:<registry>` argument: an id present in that registry (static or data pack).
    Id(Identifier),
    /// A `resource_or_tag:<registry>` argument: either an entry id (`tag == false`) or a `#tag`
    /// (`tag == true`, `id` without the leading `#`) of that registry.
    ResourceOrTag {
        /// `true` when the player wrote `#namespace:path`, `false` for a plain entry id.
        tag: bool,
        /// The canonical identifier, without any leading `#`.
        id: Identifier,
    },
    /// A `vec2` or `vec2_uncentered` argument resolved against the source: `~` offsets
    /// applied to its `x` and `z` position. `vec2` centres whole numbers on their block
    /// (`5` is `5.5`); `vec2_uncentered` keeps them as written. Resolution does not load chunks.
    Vec2([f64; 2]),
}

/// An argument's registered name and its validated value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct CommandArgument {
    /// The name from the command's usage, without its kind or brackets.
    pub name: String,
    /// The value produced by parsing and source resolution.
    pub value: CommandArgumentValue,
}

impl CommandArgument {
    /// Pair a registered argument name with its parsed value.
    pub fn new(name: String, value: CommandArgumentValue) -> Self {
        Self { name, value }
    }
}

/// A native command parsed once by the server's dispatcher, never a raw line.
///
/// Missing optional arguments are absent. Selectors are permission-checked and resolved
/// on the server before any listener runs. `entity` and `player` select exactly one;
/// `entities` and `players` select one or more, in selector order. Unhandled entities
/// are omitted, and an empty result is refused. Failed parsing or resolution produces
/// command feedback instead. Every source receives this same data on native and wasm.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct CommandInvocation {
    /// The literal path, including the registered command name and subcommands.
    pub literals: Vec<String>,
    /// Present arguments in parse order; omitted optional arguments have no entry.
    pub arguments: Vec<CommandArgument>,
    /// The level the command executes in, after `execute in`; the console's is the overworld.
    pub dimension: DimensionKey,
    /// The execution position, after `execute at` or `positioned`; the console's is the
    /// world spawn's block corner.
    pub position: [f64; 3],
    /// The entity the command executes as, after `execute as` or `execute on`; `None` for the
    /// console, command blocks, or a target that no longer resolves.
    pub entity: Option<EntityRef>,
    /// The execution rotation as `[yaw, pitch]` in degrees, after `execute at`, `rotated`, or
    /// `facing`; `[0.0, 0.0]` for the console.
    pub rotation: [f32; 2],
    player: Option<PlayerRef>,
}

impl CommandInvocation {
    /// Build an invocation from its parsed literal path, resolved arguments and execution
    /// level and position.
    pub fn new(
        literals: Vec<String>,
        arguments: Vec<CommandArgument>,
        dimension: DimensionKey,
        position: [f64; 3],
    ) -> Self {
        Self {
            literals,
            arguments,
            dimension,
            position,
            entity: None,
            rotation: [0.0, 0.0],
            player: None,
        }
    }

    /// Set the execution rotation as `[yaw, pitch]` in degrees.
    pub fn with_rotation(mut self, rotation: [f32; 2]) -> Self {
        self.rotation = rotation;
        self
    }

    /// Set the entity the command executes as.
    pub fn with_entity(mut self, entity: EntityRef) -> Self {
        self.entity = Some(entity);
        if self.player.is_some_and(|player| player.entity() != entity) {
            self.player = None;
        }
        self
    }

    /// Set the player the command executes as (also sets [`entity`](Self::entity)).
    pub fn with_player(mut self, player: PlayerRef) -> Self {
        self.entity = Some(player.entity());
        self.player = Some(player);
        self
    }

    /// The player the command executes as, when [`entity`](Self::entity) is a player.
    pub fn player(&self) -> Option<PlayerRef> {
        self.player
            .filter(|player| self.entity == Some(player.entity()))
    }

    /// The last argument registered under `name`, or `None` when it is absent.
    pub fn argument(&self, name: &str) -> Option<&CommandArgumentValue> {
        self.arguments
            .iter()
            .rev()
            .find(|argument| argument.name == name)
            .map(|argument| &argument.value)
    }
}

/// A command's outcome and the messages received by its source.
///
/// The default is an unsuccessful run with no feedback, including when a handle
/// cannot resolve or its host has no backend.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct CommandResult {
    /// Whether the command parsed and ran successfully, as `EntityRef::run_command` reports.
    pub success: bool,
    /// Success and failure messages received by the source, in order, as plain text.
    /// Player chat delivery is preserved. Silent sources have no feedback lines.
    pub feedback: Vec<String>,
}

impl CommandResult {
    /// Build a result from the execution outcome and the source's feedback lines.
    pub fn new(success: bool, feedback: Vec<String>) -> Self {
        Self { success, feedback }
    }
}

/// What `Commands::command_info` says about one command: a native mod's registered usages, or
/// vanilla's root command, or a mod's alias, with its aliases resolved (`tp` gives `teleport`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct CommandInfo {
    /// The root word, without a slash. For an alias, its target's name.
    pub name: String,
    /// Vanilla's root commands that redirect to this one (`tp` for `teleport`), or the aliases a
    /// mod's command registered (`Command::alias`), sorted.
    pub aliases: Vec<String>,
    /// The usages: a mod's `Command::usage` as it was registered, or vanilla's usages as it prints them.
    pub usages: Vec<String>,
    /// The operator level needed to run it: the lowest of a mod's usages, or vanilla's permission.
    pub level: u8,
    /// True for vanilla's command, false for one a native mod registered.
    pub vanilla: bool,
}

impl CommandInfo {
    /// A command's description, as `Commands::command_info` answers it.
    pub fn new(
        name: String,
        aliases: Vec<String>,
        usages: Vec<String>,
        level: u8,
        vanilla: bool,
    ) -> Self {
        Self {
            name,
            aliases,
            usages,
            level,
            vanilla,
        }
    }
}

pub(crate) mod command_argument;
pub(crate) mod console;
pub(crate) mod entity_selector;
pub(crate) mod owners;
pub(crate) mod reply;
pub(crate) mod suggestion;
pub(crate) mod types;

#[cfg(test)]
mod invocation_tests {
    use super::*;
    use crate::wire::{Reader, Writer};
    use crate::world::types::WorldEpoch;

    #[test]
    fn invocation_player_follows_entity_changes() {
        let epoch = WorldEpoch::new(1);
        let player = crate::__private::game::player_ref(EntityRef::new(epoch, 7), 0xabcd);
        let other = EntityRef::new(epoch, 9);

        let mut invocation = CommandInvocation::new(
            vec!["party".into()],
            Vec::new(),
            DimensionKey::OVERWORLD,
            [1.0, 64.0, -2.0],
        )
        .with_rotation([90.0, -15.0])
        .with_player(player);

        assert_eq!(invocation.rotation, [90.0, -15.0]);
        assert_eq!(invocation.entity, Some(player.entity()));
        assert_eq!(invocation.player(), Some(player));

        invocation.entity = Some(other);
        assert_eq!(invocation.player(), None);

        let as_entity = invocation.with_entity(other);
        assert_eq!(as_entity.entity, Some(other));
        assert_eq!(as_entity.player(), None);
    }

    #[test]
    fn invocation_entity_rotation_and_player_round_trip_through_wire() {
        let epoch = WorldEpoch::new(2);
        let player = crate::__private::game::player_ref(EntityRef::new(epoch, 42), 0x1234_5678);
        let invocation = CommandInvocation::new(
            vec!["quests".into(), "open".into()],
            vec![CommandArgument::new(
                "title".into(),
                CommandArgumentValue::String("Getting Started".into()),
            )],
            DimensionKey::NETHER,
            [10.5, 70.0, -3.25],
        )
        .with_rotation([180.0, 22.5])
        .with_player(player);

        let mut writer = Writer::new();
        writer.put(&invocation);
        let bytes = writer.into_bytes();
        let mut reader = Reader::new(&bytes);
        let decoded: CommandInvocation = reader.take().expect("decode invocation");
        assert!(reader.rest().is_empty(), "no trailing bytes");
        assert_eq!(decoded, invocation);
        assert_eq!(decoded.entity, Some(player.entity()));
        assert_eq!(decoded.rotation, [180.0, 22.5]);
        assert_eq!(decoded.player(), Some(player));
    }
}
