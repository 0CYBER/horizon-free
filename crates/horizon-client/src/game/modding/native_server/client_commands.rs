//! Parsed invocations for the client's own mod commands: the client-side counterpart of
//! `run_mod_command`'s `CommandInvocation`.
//!
//! A client mod registers usages with `register_client_commands` and runs them from the
//! `command` hook. The hook gets the line as typed; this module parses it against the same
//! client tree the chat box colours and completes with, and resolves its arguments against the
//! local player, so a command does not parse its own text again.

use super::super::api_values::TryIntoApi;
use super::argument_kinds::{
    custom_value, dimension_value, nbt_value, parsed_type, positional_value, resource_or_tag_value,
};
use crate::game::Game;
use horizon_client::command::{
    Arg, ArgType, Context, Dispatcher, MOD_COMMAND, NodeKind, Registries,
    args::{ItemInput, Selector},
};
use mod_api::{
    CommandArgument, CommandArgumentValue, CommandInvocation, DimensionKey, Identifier, LevelRef,
    PlayerRef,
};

/// The source a client command resolves against: the local player and where it is.
pub(super) struct ClientCommandSource {
    /// The player's position, which `~` and `^` are relative to.
    pub position: [f64; 3],
    /// The player's yaw and pitch, in degrees.
    pub rotation: [f32; 2],
    /// The dimension of the level the client shows.
    pub dimension: DimensionKey,
    /// The local player.
    pub player: PlayerRef,
    /// The local player's profile name.
    pub player_name: String,
}

/// The executable context of `line` when it is a client mod command.
///
/// The chat tree gives mod commands the `MOD_COMMAND` handler, so a vanilla command, an
/// unknown one, a malformed usage, or one the player's permission level withholds is `None`.
fn client_command_context(
    tree: &Dispatcher,
    line: &str,
    registries: &Registries,
) -> Option<Context> {
    let parse = tree.parse(line, registries);
    let (context, handler) = parse.executable().ok()?;
    // Studio's local grammar shares the handler (chat.rs with_studio_commands), and its root
    // is reserved to it (client_root_reserved), so the first literal tells them apart.
    (handler == MOD_COMMAND && context.literals.first().map(String::as_str) != Some("studio"))
        .then(|| context.clone())
}

impl Game<'_> {
    /// The parsed invocation of `line` when it is a client mod command of this connection.
    ///
    /// None without a logged-in client, for a command the client tree does not run as a mod
    /// command, and when one of its arguments cannot be resolved on a client: an entity
    /// selector other than the local player, a dimension other than the one shown, or an
    /// argument kind no client command uses.
    pub(in crate::game) fn native_client_command_invocation(
        &self,
        line: &str,
    ) -> Option<CommandInvocation> {
        let remote = self.remote.as_ref().filter(|remote| remote.logged_in)?;
        let context = client_command_context(&remote.chat_tree, line, &self.ui.registries)?;
        let player = self.local_player()?;
        let body = self.player.as_ref()?;
        let source = ClientCommandSource {
            position: [body.position.x, body.position.y, body.position.z],
            rotation: [self.yaw, self.pitch],
            dimension: self.native_level_key(),
            player,
            player_name: remote.profile_name.clone(),
        };
        let arguments = client_arguments(
            &remote.chat_tree,
            &context,
            &source,
            |dimension| self.level(dimension),
            |input, count| {
                self.command_item_stack(input, count)
                    .ok()
                    .and_then(|stack| stack.try_into_api().ok())
            },
        )?;
        Some(
            CommandInvocation::new(
                context.literals,
                arguments,
                source.dimension,
                source.position,
            )
            .with_rotation(source.rotation)
            .with_player(source.player),
        )
    }
}

/// Resolve the parsed arguments of a client command against `source`.
///
/// `level` names a level by dimension and `item` builds an item stack. Arguments the client
/// cannot resolve (see `native_client_command_invocation`) refuse the whole invocation: a
/// listener never sees a partial argument list it could take for a complete one.
fn client_arguments(
    dispatcher: &Dispatcher,
    context: &Context,
    source: &ClientCommandSource,
    level: impl Fn(&str) -> Option<LevelRef>,
    item: impl Fn(&ItemInput, u32) -> Option<mod_api::ItemStack>,
) -> Option<Vec<CommandArgument>> {
    use CommandArgumentValue as Value;
    let mut arguments = Vec::with_capacity(context.args.len());
    for argument in &context.args {
        let ty = parsed_type(dispatcher, &context.nodes, argument.range);
        let value = match &argument.value {
            Arg::Str(text) if matches!(ty.as_ref(), Some(ArgType::Nbt)) => nbt_value(text).ok()?,
            Arg::Str(value) => Value::String(value.clone()),
            Arg::Int(value) => Value::Integer(*value),
            Arg::Long(value) => Value::Long(*value),
            Arg::Double(value) => Value::Number(*value),
            Arg::Bool(value) => Value::Boolean(*value),
            Arg::Entity(selector) => {
                // The parsed node, not its name, determines cardinality, as on the server.
                let (single, players) = context.nodes.iter().find_map(|(node, range)| {
                    if *range != argument.range {
                        return None;
                    }
                    match &dispatcher.nodes[*node].kind {
                        NodeKind::Argument {
                            ty: ArgType::Entity { single, players },
                            ..
                        } => Some((*single, *players)),
                        _ => None,
                    }
                })?;
                client_entity_value(selector, single, players, source)?
            }
            Arg::Coords(coordinates) => positional_value(
                ty.as_ref(),
                coordinates,
                coordinates.position(source.position, source.rotation),
                source.rotation,
            ),
            Arg::Item(input) => Value::Item(item(input, 1)?),
            Arg::Resource(id) if matches!(ty.as_ref(), Some(ArgType::Dimension)) => {
                // The level shown, never one the server only opened for viewing: `level`
                // resolves those too (native_viewed_levels.rs).
                let shown = source.dimension;
                dimension_value(id, |dimension| {
                    level(dimension).filter(|level| level.dimension() == shown)
                })
                .ok()?
            }
            Arg::Resource(id) if matches!(ty.as_ref(), Some(ArgType::ResOrTagKey(_))) => {
                resource_or_tag_value(id).ok()?
            }
            Arg::Resource(id) => Value::Id(Identifier::parse(id).ok()?),
            Arg::Custom { kind, value } => custom_value(kind, value.clone()),
            _ => return None,
        };
        arguments.push(CommandArgument::new(argument.name.clone(), value));
    }
    Some(arguments)
}

/// The value of an entity argument that selects the local player, as `players` and `single`
/// say. Only a bare `@s`, the player's own name and their UUID resolve on a client: it knows
/// no other entity for a selector to pick.
fn client_entity_value(
    selector: &Selector,
    single: bool,
    players: bool,
    source: &ClientCommandSource,
) -> Option<CommandArgumentValue> {
    let at_self = Selector {
        kind: 's',
        limit: 1,
        include_entities: true,
        ..Selector::default()
    };
    let by_name = Selector {
        kind: '\0',
        limit: 1,
        player_name: Some(source.player_name.clone()),
        ..Selector::default()
    };
    let by_uuid = Selector {
        kind: '\0',
        limit: 1,
        include_entities: true,
        uuid: Some(source.player.uuid()),
        ..Selector::default()
    };
    if selector != &at_self && selector != &by_name && selector != &by_uuid {
        return None;
    }
    let player = source.player;
    Some(if players {
        if single {
            CommandArgumentValue::Player(player)
        } else {
            CommandArgumentValue::Players(vec![player])
        }
    } else if single {
        CommandArgumentValue::Entity(player.entity())
    } else {
        CommandArgumentValue::Entities(vec![player.entity()])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::CommandArgumentValue;

    fn chat_tree(commands: &[mod_api::Command]) -> Dispatcher {
        let vanilla = horizon_client::command::vanilla::game_dispatcher();
        let arguments = super::super::command_arguments();
        let (tree, _, problems) =
            super::super::command_tree(commands, |name| vanilla.find(name).is_some(), &arguments);
        assert!(problems.is_empty(), "{problems:?}");
        let mut chat = vanilla.clone();
        super::super::register_dispatcher(&mut chat, &tree, MOD_COMMAND, &arguments);
        chat
    }

    fn source() -> ClientCommandSource {
        let epoch = mod_api::WorldEpoch::new(1);
        let entity = mod_api::EntityRef::new(epoch, 7);
        ClientCommandSource {
            position: [10.5, 64.0, -3.5],
            rotation: [90.0, 15.0],
            dimension: DimensionKey::OVERWORLD,
            player: mod_api::__private::game::player_ref(entity, 42),
            player_name: "Steve".to_owned(),
        }
    }

    fn overworld(id: &str) -> Option<LevelRef> {
        (id == "minecraft:overworld")
            .then(|| LevelRef::new(mod_api::WorldEpoch::new(1), DimensionKey::OVERWORLD))
    }

    fn arguments(line: &str) -> Option<Vec<CommandArgument>> {
        let tree = chat_tree(&[
            mod_api::Command::new("vals <a:word> <b:integer> <c:number> <d:boolean>"),
            mod_api::Command::new("vec <at:vec3>"),
            mod_api::Command::new("box <at:block_pos>"),
            mod_api::Command::new("aim <rot:rotation>"),
            mod_api::Command::new("here <who:player> <one:entity>"),
            mod_api::Command::new("many <who:players>"),
            mod_api::Command::new("dim <level:dimension>"),
            mod_api::Command::new("nbt <data:nbt>"),
            mod_api::Command::new("id <id:id>"),
        ]);
        // Selectors need the operator level vanilla asks for.
        let registries = Registries {
            permission: 2,
            ..Registries::default()
        };
        let context = client_command_context(&tree, line, &registries)?;
        client_arguments(&tree, &context, &source(), overworld, |_, _| None)
    }

    #[test]
    fn client_command_arguments_keep_their_parsed_types() {
        assert_eq!(
            arguments("vals fast 7 1.5 true").unwrap(),
            [
                CommandArgument::new("a".into(), CommandArgumentValue::String("fast".into())),
                CommandArgument::new("b".into(), CommandArgumentValue::Integer(7)),
                CommandArgument::new("c".into(), CommandArgumentValue::Number(1.5)),
                CommandArgument::new("d".into(), CommandArgumentValue::Boolean(true)),
            ]
        );
        assert_eq!(
            arguments("vec 1 2 3").unwrap(),
            [CommandArgument::new(
                "at".into(),
                CommandArgumentValue::Vec3([1.5, 2.0, 3.5])
            )]
        );
        assert_eq!(
            arguments("vec ~ ~2 ~").unwrap(),
            [CommandArgument::new(
                "at".into(),
                CommandArgumentValue::Vec3([10.5, 66.0, -3.5])
            )]
        );
        assert_eq!(
            arguments("box ~2 ~ ~-1").unwrap(),
            [CommandArgument::new(
                "at".into(),
                CommandArgumentValue::BlockPos([12, 64, -5])
            )]
        );
        assert_eq!(
            arguments("aim 90 ~").unwrap(),
            [CommandArgument::new(
                "rot".into(),
                CommandArgumentValue::Rotation([90.0, 15.0])
            )]
        );
        // A free identifier kind is delivered as its canonical string.
        assert_eq!(
            arguments("id mymod:thing").unwrap(),
            [CommandArgument::new(
                "id".into(),
                CommandArgumentValue::String("mymod:thing".into())
            )]
        );
        let nbt = arguments("nbt {x:1}").unwrap();
        assert!(matches!(&nbt[0].value, CommandArgumentValue::Nbt(_)));
    }

    #[test]
    fn client_command_entities_resolve_only_to_the_local_player() {
        let player = source().player;
        assert_eq!(
            arguments("here @s @s").unwrap(),
            [
                CommandArgument::new("who".into(), CommandArgumentValue::Player(player)),
                CommandArgument::new("one".into(), CommandArgumentValue::Entity(player.entity())),
            ]
        );
        assert_eq!(
            arguments("here Steve @s").unwrap()[0].value,
            CommandArgumentValue::Player(player)
        );
        assert_eq!(
            arguments("many @s").unwrap(),
            [CommandArgument::new(
                "who".into(),
                CommandArgumentValue::Players(vec![player])
            )]
        );
        assert!(arguments("here Alex @s").is_none());
        assert!(arguments("here @s @e").is_none());
        // A selector the player argument cannot take fails at parse.
        assert!(arguments("here @e @s").is_none());
        // Options make the selector more than the bare local player it cannot check.
        assert!(arguments("here @s[distance=..5] @s").is_none());
    }

    #[test]
    fn studio_commands_are_not_mod_invocations() {
        let mut tree = chat_tree(&[mod_api::Command::new("mine <count:integer>")]);
        let studio = tree.literal(0, "studio");
        tree.executes(studio, MOD_COMMAND);
        let registries = Registries::default();
        assert!(client_command_context(&tree, "studio", &registries).is_none());
        assert!(client_command_context(&tree, "mine 3", &registries).is_some());
    }

    #[test]
    fn a_viewed_level_is_not_the_shown_dimension() {
        let tree = chat_tree(&[mod_api::Command::new("dim <level:dimension>")]);
        let context =
            client_command_context(&tree, "dim minecraft:the_nether", &Registries::default())
                .unwrap();
        // A resolver that has both levels: the shown overworld and a viewed nether.
        let both = |id: &str| {
            let key = match id {
                "minecraft:overworld" => DimensionKey::OVERWORLD,
                "minecraft:the_nether" => DimensionKey::NETHER,
                _ => return None,
            };
            Some(LevelRef::new(mod_api::WorldEpoch::new(1), key))
        };
        assert!(client_arguments(&tree, &context, &source(), both, |_, _| None).is_none());
    }

    #[test]
    fn client_command_dimensions_resolve_only_for_the_shown_level() {
        let level = LevelRef::new(mod_api::WorldEpoch::new(1), DimensionKey::OVERWORLD);
        assert_eq!(
            arguments("dim minecraft:overworld").unwrap(),
            [CommandArgument::new(
                "level".into(),
                CommandArgumentValue::Dimension(level)
            )]
        );
        assert!(arguments("dim minecraft:the_nether").is_none());
    }

    #[test]
    fn only_executable_client_mod_commands_have_an_invocation() {
        let tree = chat_tree(&[mod_api::Command::new("xmode <mode:word>")]);
        let registries = Registries::default();
        assert!(client_command_context(&tree, "xmode fast", &registries).is_some());
        assert!(client_command_context(&tree, "xmode", &registries).is_none());
        assert!(client_command_context(&tree, "xmode fast extra", &registries).is_none());
        assert!(client_command_context(&tree, "not_registered", &registries).is_none());
        // Vanilla's own command runs, but not as a client mod command.
        assert!(tree.parse("help", &registries).executable().is_ok());
        assert!(client_command_context(&tree, "help", &registries).is_none());
        // An operator-only usage is withheld below its level, as the chat tree withholds it.
        let tree = chat_tree(&[mod_api::Command::op("cop", 2)]);
        assert!(client_command_context(&tree, "cop", &registries).is_none());
        let operator = Registries {
            permission: 2,
            ..Default::default()
        };
        assert!(client_command_context(&tree, "cop", &operator).is_some());
    }
}
