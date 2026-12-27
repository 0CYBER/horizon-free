//! The command tree a server sends (ClientboundCommandsPacket) as a
//! dispatcher the chat parses, colours and completes with
//! (ClientPacketListener.handleCommands).
//!
//! The packet holds each argument's parser and its network properties. A
//! node the client's own vanilla tree has at the same path takes that node's
//! argument type and suggestion provider (the parsers' suggestion lists and
//! the custom providers are the same code on both sides); any other node
//! (another server's or a mod's) gets the type its parser and properties
//! describe.
use super::{ArgType, Dispatcher, Node, NodeKind, Suggests};
use horizon_protocol::packets::play::{
    ARGUMENT_TYPES, ArgumentProperties, Commands, NodeSuggestions,
};
use std::{
    collections::{HashSet, VecDeque},
    sync::{Mutex, OnceLock},
};

/// The command id of every executable node of a server's tree: the chat
/// sends the command, the server runs it.
pub const SERVER_COMMAND: &str = "server";

/// The dispatcher for a server's tree. `local` is the client's own tree
/// (vanilla's), whose matching nodes lend their types and providers.
pub fn from_packet(packet: &Commands, local: &Dispatcher) -> Dispatcher {
    let count = packet.nodes.len();
    if count == 0 {
        // Decoding refuses an empty tree; one built otherwise has no commands.
        return Dispatcher::new();
    }
    let root = usize::try_from(packet.root)
        .ok()
        .filter(|&r| r < count)
        .unwrap_or(0);
    // The packet's root becomes node 0, the others follow in packet order.
    let index = |i: usize| -> usize {
        if i == root {
            0
        } else if i < root {
            i + 1
        } else {
            i
        }
    };
    let valid = |c: &i32| usize::try_from(*c).ok().filter(|&c| c < count);
    // The local node at the same path, found breadth first from the roots
    // along children (redirects are not paths of their own).
    let mut matched: Vec<Option<usize>> = vec![None; count];
    matched[root] = Some(0);
    let mut queue = VecDeque::from([root]);
    let mut seen = HashSet::from([root]);
    while let Some(n) = queue.pop_front() {
        for c in packet.nodes[n].children.iter().filter_map(valid) {
            if !seen.insert(c) {
                continue;
            }
            let node = &packet.nodes[c];
            matched[c] = matched[n].and_then(|l| {
                local.nodes[l].children.iter().copied().find(|&lc| {
                    let ln = &local.nodes[lc];
                    ln.name() == node.name
                        && matches!(
                            (&ln.kind, node.kind),
                            (NodeKind::Literal(_), 1) | (NodeKind::Argument { .. }, 2)
                        )
                })
            });
            queue.push_back(c);
        }
    }
    let mut nodes = vec![None; count];
    for (i, node) in packet.nodes.iter().enumerate() {
        let local_node = matched[i].map(|l| &local.nodes[l]);
        let kind = match node.kind {
            1 => NodeKind::Literal(node.name.clone()),
            2 => {
                let ty = match local_node.map(|l| &l.kind) {
                    Some(NodeKind::Argument { ty, .. }) => ty.clone(),
                    _ => node
                        .parser
                        .as_ref()
                        .map_or(ArgType::Word, |(id, props)| argument_type(*id, props)),
                };
                let ty = match ty {
                    ArgType::ResourceOrId("minecraft:loot_table") => ArgType::ServerLootTable,
                    _ => ty,
                };
                NodeKind::Argument {
                    name: node.name.clone(),
                    ty,
                }
            }
            _ => NodeKind::Root,
        };
        // The server's providers, as the client knows them
        // (ArgumentNodeStub.build): its own custom ones arrive as `ask_server`.
        let suggests = node.suggestions.as_ref().and_then(provider).or_else(|| {
            // ClientSuggestionProvider.suggestRegistryElements: reloadable loot tables
            // are not in the client's registry access, so request the server's IDs.
            // `/locate`'s registries likewise: the structure registry is never
            // sent to clients, and a server's biome/poi registries may hold
            // datapack entries this client lacks, so request the server's IDs
            // and merge them with the local completions.
            let registry = match &kind {
                NodeKind::Argument {
                    ty:
                        ArgType::ResOrTag(r)
                        | ArgType::ResOrTagKey(r)
                        | ArgType::Res(r)
                        | ArgType::ResKey(r)
                        | ArgType::ResourceOrId(r),
                    ..
                } => Some(*r),
                _ => None,
            };
            // Only the arguments switched here keep their local completions
            // (`AskServerLocal`); a node the server itself sent as
            // `ask_server` never reaches this branch and keeps plain
            // `AskServer`, so names the server hides stay hidden.
            if matches!(
                &kind,
                NodeKind::Argument {
                    ty: ArgType::ServerLootTable,
                    ..
                }
            ) {
                Some(Suggests::AskServer)
            } else if matches!(
                registry,
                Some(
                    "minecraft:worldgen/structure"
                        | "minecraft:worldgen/biome"
                        | "minecraft:point_of_interest_type"
                        | "minecraft:worldgen/structure_set"
                        | "minecraft:worldgen/template_pool"
                        | "minecraft:worldgen/configured_feature"
                        | "minecraft:worldgen/placed_feature"
                        | "minecraft:advancement"
                        | "minecraft:recipe"
                        | "minecraft:loot_table"
                        | "minecraft:predicate"
                        | "minecraft:item_modifier"
                        | "minecraft:worldgen/feature"
                )
            ) {
                Some(Suggests::AskServerLocal)
            } else {
                None
            }
        });
        nodes[index(i)] = Some(Node {
            kind: if i == root { NodeKind::Root } else { kind },
            children: node.children.iter().filter_map(valid).map(index).collect(),
            command: node.executable.then_some(SERVER_COMMAND),
            redirect: node.redirect.as_ref().and_then(valid).map(index),
            // The server sent only what the player may use.
            permission: 0,
            execution_permission: 0,
            suggests,
            restricted: node.restricted,
        });
    }
    let mut d = Dispatcher::new();
    d.nodes = nodes.into_iter().flatten().collect();
    d
}

/// The client's provider for a node's (`SerializableCustomSuggestion.createClientProvider`). The
/// sounds, post effects and literal strings the client would list itself come from the server's
/// own provider instead, which lists the same.
fn provider(suggestions: &NodeSuggestions) -> Option<Suggests> {
    match suggestions.name() {
        "minecraft:summonable_entities" => Some(Suggests::SummonableEntities),
        "minecraft:ask_server"
        | "minecraft:available_sounds"
        | "minecraft:post_effects"
        | "minecraft:literal" => Some(Suggests::AskServer),
        _ => None,
    }
}

/// The longest registry id kept, and how many distinct ones: a game knows a few hundred
/// registries, with ids far shorter.
const MAX_NAME: usize = 256;
const MAX_NAMES: usize = 1024;

/// A registry name kept for the life of the game (argument types hold
/// `&'static str`): each distinct name is stored once. The names come from the server's command
/// tree, so a server sending trees of new 32 KiB names packet after packet leaked memory until
/// the client ran out: a name too long, not a resource location, or past [`MAX_NAMES`] is kept
/// as "" instead (no suggestions for that argument), where vanilla's tree frees its keys anyway.
fn intern(name: &str) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    intern_in(&mut names, name)
}
fn intern_in(names: &mut HashSet<&'static str>, name: &str) -> &'static str {
    if let Some(&n) = names.get(name) {
        return n;
    }
    let resource_location = name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/' | b':'));
    if name.len() > MAX_NAME || !resource_location || names.len() >= MAX_NAMES {
        return "";
    }
    let n: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(n);
    n
}

/// The argument type a parser and its properties describe
/// (ArgumentTypeInfo.Template.instantiate).
pub fn argument_type(id: i32, props: &[u8]) -> ArgType {
    let Some(name) = usize::try_from(id).ok().and_then(|i| ARGUMENT_TYPES.get(i)) else {
        return ArgType::Word;
    };
    let p = ArgumentProperties::decode(id, props).unwrap_or(ArgumentProperties::None);
    let registry = || match &p {
        ArgumentProperties::Registry(r) => intern(r),
        _ => "",
    };
    match *name {
        "minecraft:bool" => ArgType::Bool,
        "minecraft:integer" => match p {
            ArgumentProperties::Integer { min, max } => ArgType::Integer {
                min: min.unwrap_or(i32::MIN),
                max: max.unwrap_or(i32::MAX),
            },
            _ => ArgType::Integer {
                min: i32::MIN,
                max: i32::MAX,
            },
        },
        "minecraft:long" | "brigadier:long" => match p {
            ArgumentProperties::Long { min, max } => ArgType::Long {
                min: min.unwrap_or(i64::MIN),
                max: max.unwrap_or(i64::MAX),
            },
            _ => ArgType::Long {
                min: i64::MIN,
                max: i64::MAX,
            },
        },
        "minecraft:float" => match p {
            ArgumentProperties::Float { min, max } => ArgType::Float {
                min: min.unwrap_or(f32::MIN),
                max: max.unwrap_or(f32::MAX),
            },
            _ => ArgType::Float {
                min: f32::MIN,
                max: f32::MAX,
            },
        },
        "minecraft:double" => match p {
            ArgumentProperties::Double { min, max } => ArgType::Double {
                min: min.unwrap_or(f64::MIN),
                max: max.unwrap_or(f64::MAX),
            },
            _ => ArgType::Double {
                min: f64::MIN,
                max: f64::MAX,
            },
        },
        "minecraft:word" => ArgType::Word,
        "minecraft:quoted_string" => ArgType::Str,
        "minecraft:greedy_string" => ArgType::Greedy,
        "minecraft:entity" => match p {
            ArgumentProperties::Entity {
                single,
                players_only,
            } => ArgType::Entity {
                single,
                players: players_only,
            },
            _ => ArgType::Entity {
                single: false,
                players: false,
            },
        },
        "minecraft:game_profile" => ArgType::GameProfile,
        "minecraft:block_pos" => ArgType::BlockPos,
        "minecraft:column_pos" => ArgType::ColumnPos,
        "minecraft:vec3" => ArgType::Vec3 {
            center: matches!(
                p,
                ArgumentProperties::Vec3 {
                    center_correct: true
                }
            ),
        },
        "minecraft:vec2" => ArgType::Vec2 {
            center: !matches!(
                p,
                ArgumentProperties::Vec2 {
                    center_correct: false
                }
            ),
        },
        "minecraft:block_state" => ArgType::BlockState,
        "minecraft:block_predicate" => ArgType::BlockPredicate,
        "minecraft:item_stack" => ArgType::Item,
        "minecraft:item_predicate" => ArgType::ItemPredicate,
        "minecraft:team_color" => ArgType::TeamColor,
        "minecraft:hex_color" => ArgType::HexColor,
        "minecraft:component" => ArgType::Component,
        "minecraft:style" => ArgType::Style,
        "minecraft:message" => ArgType::Message,
        "minecraft:nbt_compound_tag" => ArgType::Nbt,
        "minecraft:nbt_tag" => ArgType::NbtTag,
        "minecraft:nbt_path" => ArgType::NbtPath,
        "minecraft:objective" => ArgType::Objective,
        "minecraft:objective_criteria" => ArgType::Criteria,
        "minecraft:operation" => ArgType::Operation,
        "minecraft:particle" => ArgType::Particle,
        "minecraft:angle" => ArgType::Angle,
        "minecraft:rotation" => ArgType::Rotation,
        "minecraft:scoreboard_slot" => ArgType::ScoreboardSlot,
        "minecraft:score_holder" => ArgType::ScoreHolder {
            multiple: matches!(p, ArgumentProperties::ScoreHolder { multiple: true }),
        },
        "minecraft:swizzle" => ArgType::Swizzle,
        "minecraft:team" => ArgType::Team,
        "minecraft:item_slot" => ArgType::Slot,
        "minecraft:item_slots" => ArgType::Slots,
        "minecraft:resource_location" => ArgType::Id("none"),
        "minecraft:function" => ArgType::Function,
        "minecraft:entity_anchor" => ArgType::Anchor,
        "minecraft:int_range" => ArgType::IntRange,
        "minecraft:float_range" => ArgType::FloatRange,
        "minecraft:dimension" => ArgType::Dimension,
        "minecraft:gamemode" => ArgType::GameMode,
        "minecraft:time" => match p {
            ArgumentProperties::Time { min, max } => ArgType::Time {
                min: min.unwrap_or(i32::MIN),
                max: max.unwrap_or(i32::MAX),
            },
            _ => ArgType::Time {
                min: i32::MIN,
                max: i32::MAX,
            },
        },
        "minecraft:resource_or_tag" => ArgType::ResOrTag(registry()),
        "minecraft:resource_or_tag_key" => ArgType::ResOrTagKey(registry()),
        "minecraft:resource" => ArgType::Res(registry()),
        "minecraft:resource_key" => ArgType::ResKey(registry()),
        "minecraft:resource_selector" => ArgType::ResourceSelector(registry()),
        "minecraft:template_mirror" => ArgType::Enum(&["none", "front_back", "left_right"]),
        "minecraft:template_rotation" => {
            ArgType::Enum(&["none", "clockwise_90", "180", "counterclockwise_90"])
        }
        "minecraft:heightmap" => ArgType::Enum(&[
            "world_surface",
            "motion_blocking",
            "motion_blocking_no_leaves",
            "ocean_floor",
        ]),
        "minecraft:swing_animation" => ArgType::Enum(&["none", "whack", "stab"]),
        "minecraft:loot_table" => ArgType::ResourceOrId("minecraft:loot_table"),
        "minecraft:loot_predicate" => ArgType::ResourceOrId("minecraft:predicate"),
        "minecraft:loot_modifier" => ArgType::ResourceOrId("minecraft:item_modifier"),
        "minecraft:context_float_provider" => {
            ArgType::ResourceOrId("minecraft:context_float_provider")
        }
        "minecraft:context_int_provider" => ArgType::ResourceOrId("minecraft:context_int_provider"),
        "minecraft:slot_source" => ArgType::SlotSource,
        "minecraft:dialog" => ArgType::ResourceOrId("minecraft:dialog"),
        "minecraft:feature" => ArgType::ResourceOrId("minecraft:worldgen/feature"),
        "minecraft:uuid" => ArgType::Uuid,
        _ => ArgType::Word,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_registry_names_are_kept_within_bounds() {
        // A set of its own: the game's is shared with every other test.
        let mut names = HashSet::new();
        let item = intern_in(&mut names, "minecraft:item");
        assert_eq!(item, "minecraft:item");
        assert!(std::ptr::eq(item, intern_in(&mut names, "minecraft:item")));
        // Too long, or not a resource location: not kept.
        assert_eq!(intern_in(&mut names, &"a".repeat(32767)), "");
        assert_eq!(intern_in(&mut names, "Not A Registry"), "");
        // However many distinct names a server sends, the set stops growing.
        for i in 0..2 * MAX_NAMES {
            intern_in(&mut names, &format!("evil:registry_{i}"));
        }
        assert_eq!(names.len(), MAX_NAMES);
        assert_eq!(intern_in(&mut names, "evil:one_more_after_the_cap"), "");
        assert!(
            std::ptr::eq(item, intern_in(&mut names, "minecraft:item")),
            "kept names stay"
        );
    }
    use horizon_protocol::{
        buf::{Codec, Reader, Writer},
        packets::play::CommandNode,
    };

    fn literal(name: &str, children: Vec<i32>, executable: bool) -> CommandNode {
        CommandNode {
            kind: 1,
            executable,
            restricted: false,
            children,
            redirect: None,
            name: name.into(),
            parser: None,
            suggestions: None,
        }
    }

    fn argument(name: &str, parser: &str, props: Vec<u8>, executable: bool) -> CommandNode {
        let id = ARGUMENT_TYPES.iter().position(|p| *p == parser).unwrap() as i32;
        CommandNode {
            kind: 2,
            executable,
            restricted: false,
            children: Vec::new(),
            redirect: None,
            name: name.into(),
            parser: Some((id, props)),
            suggestions: Some(NodeSuggestions::ask_server()),
        }
    }

    /// A tree with the root last (as vanilla's numbering need not put it
    /// first), a vanilla command and one the client does not know.
    fn packet() -> Commands {
        let mut range = Writer::new();
        range.u8(3);
        range.i32(1);
        range.i32(64);
        Commands {
            nodes: vec![
                literal("give", vec![2], false),
                literal("warp", vec![3], false),
                argument("targets", "minecraft:entity", vec![2], false),
                argument("count", "minecraft:integer", range.data, true),
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0, 1],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 4,
        }
    }

    /// `stop` runs but is restricted, `say <message>` signs, `list` is plain.
    fn tree_for_checks() -> Dispatcher {
        let mut stop = literal("stop", Vec::new(), true);
        stop.restricted = true;
        let tree = Commands {
            nodes: vec![
                stop,
                literal("say", vec![2], false),
                argument("message", "minecraft:message", Vec::new(), true),
                literal("list", Vec::new(), true),
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0, 1, 3],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 4,
        };
        from_packet(&tree, &Dispatcher::new())
    }

    #[test]
    fn is_valid_needs_a_whole_command_that_runs() {
        let tree = tree_for_checks();
        let reg = crate::Registries::default();
        assert!(tree.parse("list", &reg).is_valid());
        assert!(tree.parse("say hello", &reg).is_valid());
        // Unknown, stopping short of a command, and with something left over.
        assert!(!tree.parse("nosuchcommand", &reg).is_valid());
        assert!(!tree.parse("say", &reg).is_valid());
        assert!(!tree.parse("list extra", &reg).is_valid());
    }

    #[test]
    fn without_restricted_drops_only_restricted_nodes() {
        let tree = tree_for_checks();
        let reg = crate::Registries::default();
        assert!(tree.parse("stop", &reg).is_valid());
        let restricted = tree.without_restricted();
        assert!(!restricted.parse("stop", &reg).is_valid());
        assert!(restricted.parse("list", &reg).is_valid());
        assert!(restricted.parse("say hello", &reg).is_valid());
    }

    fn root(children: Vec<i32>) -> CommandNode {
        CommandNode {
            kind: 0,
            executable: false,
            restricted: false,
            children,
            redirect: None,
            name: String::new(),
            parser: None,
            suggestions: None,
        }
    }

    #[test]
    fn a_tree_without_its_root_has_no_commands() {
        let reg = crate::Registries::default();
        let empty = from_packet(
            &Commands {
                nodes: Vec::new(),
                root: 0,
            },
            &Dispatcher::new(),
        );
        assert!(matches!(empty.nodes[0].kind, NodeKind::Root));
        assert!(!empty.parse("list", &reg).is_valid());
        // A root outside the tree, either way: node 0 stands in for it.
        for outside in [-1, 2, i32::MAX] {
            let nodes = vec![root(vec![1]), literal("list", Vec::new(), true)];
            let d = from_packet(
                &Commands {
                    nodes,
                    root: outside,
                },
                &Dispatcher::new(),
            );
            assert!(d.parse("list", &reg).is_valid(), "root {outside}");
        }
    }

    /// `a a a …`, `len` literals below `chain`, the last one runs.
    fn chain(len: usize) -> Dispatcher {
        let mut nodes = vec![root(vec![1]), literal("chain", vec![2], false)];
        for i in 0..len {
            let last = i + 1 == len;
            let next = if last { vec![] } else { vec![(i + 3) as i32] };
            nodes.push(literal("a", next, last));
        }
        from_packet(&Commands { nodes, root: 0 }, &Dispatcher::new())
    }

    #[test]
    fn a_usage_line_stops_down_a_long_chain() {
        let usage = |d: &Dispatcher| d.smart_usage(0, 0).remove(0).1;
        assert_eq!(usage(&chain(3)), "chain a a a");
        // Brigadier recursed once per node: 300,000 of them overflowed a stack of this size,
        // and joined each level's text to the rest, quadratic in the length.
        let long = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || usage(&chain(300_000)))
            .unwrap()
            .join()
            .unwrap();
        let expected = format!("chain{} ...", " a".repeat(crate::MAX_USAGE_CHAIN - 1));
        assert_eq!(long, expected);
    }

    /// `levels` levels of two word arguments, each leading to both of the next level.
    fn shared_levels(levels: usize) -> Dispatcher {
        let mut nodes = vec![root(vec![1]), literal("p", vec![2, 3], false)];
        for level in 0..levels {
            let last = level + 1 == levels;
            let next = if last {
                vec![]
            } else {
                let first = (2 * level + 4) as i32;
                vec![first, first + 1]
            };
            for name in ["x", "y"] {
                let mut node = argument(name, "minecraft:word", Vec::new(), last);
                node.children = next.clone();
                nodes.push(node);
            }
        }
        from_packet(&Commands { nodes, root: 0 }, &Dispatcher::new())
    }

    #[test]
    fn a_parse_stops_after_a_bounded_number_of_tries() {
        let reg = crate::Registries::default();
        let parse = |levels: usize| {
            let input = format!("p{}", " w".repeat(levels));
            let (parse, visits) = shared_levels(levels).parse_counted(&input, 0, &reg);
            (parse.is_valid(), visits)
        };
        // Every branch is tried: `p` and 2 + 4 + … + 2^levels arguments, each looked at once
        // by its parent's selection and once tried.
        assert_eq!(parse(10), (true, 2 * ((1 << 11) - 1)));
        assert_eq!(parse(14), (true, 2 * ((1 << 15) - 1)));
        // 2^41 tries without the budget; past it the command does not parse.
        let (valid, visits) = parse(40);
        assert!(!valid);
        assert!(visits <= crate::MAX_PARSE_VISITS + 64, "{visits}");
    }

    #[test]
    fn looking_at_children_counts_against_the_parse_budget() {
        // `p` has `wide` word arguments that all lead to one shared argument with `wide`
        // literal children. `p a b missing` reaches the shared argument once per branch, and
        // each time looks at all of its literals to find none that matches, so the tries alone
        // stay near 2 * `wide` while the looking is `wide` squared.
        let wide = 1_000;
        let shared = wide + 2;
        let mut nodes = vec![
            root(vec![1]),
            literal("p", (2..shared as i32).collect(), false),
        ];
        for i in 0..wide {
            let mut node = argument(&format!("w{i}"), "minecraft:word", Vec::new(), false);
            node.children = vec![shared as i32];
            nodes.push(node);
        }
        let first_literal = shared as i32 + 1;
        let mut middle = argument("s", "minecraft:word", Vec::new(), false);
        middle.children = (first_literal..first_literal + wide as i32).collect();
        nodes.push(middle);
        for i in 0..wide {
            nodes.push(literal(&format!("l{i}"), vec![], true));
        }
        let tree = from_packet(&Commands { nodes, root: 0 }, &Dispatcher::new());
        let reg = crate::Registries::default();
        let (parse, visits) = tree.parse_counted("p a b missing", 0, &reg);
        assert!(!parse.is_valid());
        assert!(visits > crate::MAX_PARSE_VISITS, "{visits}");
        assert!(visits <= crate::MAX_PARSE_VISITS + wide, "{visits}");
    }

    /// `/locate`'s registry arguments ask the server in a multiplayer tree
    /// (the structure registry is never sent to clients; the server's biome
    /// and poi registries may hold datapack entries), whatever provider the
    /// packet carried.
    #[test]
    fn locate_arguments_ask_the_server() {
        let mut props = Writer::new();
        props.string("minecraft:worldgen/biome");
        let mut structure = argument("biome", "minecraft:resource_or_tag", props.data, true);
        structure.suggestions = None;
        let packet = Commands {
            nodes: vec![
                literal("locate", vec![1], false),
                structure,
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 2,
        };
        let tree = from_packet(&packet, &Dispatcher::new());
        let node = tree
            .nodes
            .iter()
            .find(|n| matches!(&n.kind, NodeKind::Argument { name, .. } if name == "biome"))
            .expect("the biome argument");
        assert_eq!(node.suggests, Some(Suggests::AskServerLocal));
    }

    /// An argument the server itself sent as `ask_server` keeps plain
    /// `AskServer`: no local names are added, so names the server hides or
    /// filters stay hidden.
    #[test]
    fn server_sent_ask_server_gets_no_local_completions() {
        let mut props = Writer::new();
        props.string("minecraft:worldgen/biome");
        // `argument` carries the packet's `ask_server` provider, as sent.
        let biome = argument("biome", "minecraft:resource_or_tag", props.data, true);
        let packet = Commands {
            nodes: vec![
                literal("locate", vec![1], false),
                literal("biome", vec![2], false),
                biome,
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 3,
        };
        let tree = from_packet(&packet, &Dispatcher::new());
        let node = tree
            .nodes
            .iter()
            .find(|n| matches!(&n.kind, NodeKind::Argument { name, .. } if name == "biome"))
            .expect("the biome argument");
        assert_eq!(node.suggests, Some(Suggests::AskServer));
        let mut reg = crate::Registries::default();
        reg.by_registry.insert(
            "minecraft:worldgen/biome".to_owned(),
            crate::RegistryIds {
                ids: vec!["custom:dark_cavern".to_owned()],
                tags: Vec::new(),
            },
        );
        let typed = "locate biome dark_cav";
        let parse = tree.parse(typed, &reg);
        let (_, list, ask) = tree.client_suggestions_asking(&parse, typed.len(), &reg);
        assert!(ask);
        assert!(
            list.is_empty(),
            "no local names for a server-sent ask_server: {:?}",
            list.iter().map(|s| &s.text).collect::<Vec<_>>()
        );
    }

    /// An ask-server registry argument keeps its local completions as the
    /// fallback: the server's reply merges with them, it does not replace
    /// them.
    #[test]
    fn locate_arguments_keep_local_completions() {
        let mut props = Writer::new();
        props.string("minecraft:worldgen/biome");
        let mut biome = argument("biome", "minecraft:resource_or_tag", props.data, true);
        biome.suggestions = None;
        let packet = Commands {
            nodes: vec![
                literal("locate", vec![1], false),
                literal("biome", vec![2], false),
                biome,
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 3,
        };
        let tree = from_packet(&packet, &Dispatcher::new());
        let mut reg = crate::Registries::default();
        reg.by_registry.insert(
            "minecraft:worldgen/biome".to_owned(),
            crate::RegistryIds {
                ids: vec![
                    "minecraft:plains".to_owned(),
                    "custom:dark_cavern".to_owned(),
                ],
                tags: Vec::new(),
            },
        );
        let typed = "locate biome dark_cav";
        let parse = tree.parse(typed, &reg);
        let (_, list, ask) = tree.client_suggestions_asking(&parse, typed.len(), &reg);
        assert!(ask);
        assert!(
            list.iter().any(|s| s.text == "custom:dark_cavern"),
            "local candidates kept: {:?}",
            list.iter().map(|s| &s.text).collect::<Vec<_>>()
        );
    }

    #[test]
    fn argument_nodes_round_trip() {
        let p = packet();
        let mut w = Writer::new();
        Commands::write(&p, &mut w);
        let back = Commands::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(back, p);
    }

    /// What a client signs (SignableCommand.of over the server's tree): the
    /// message arguments of vanilla's /msg and of a command the client does
    /// not know, and nothing for a command without one.
    #[test]
    fn signable_arguments_of_a_server_tree() {
        let mut shout = argument("text", "minecraft:message", vec![], true);
        shout.suggestions = None;
        let mut targets = argument("targets", "minecraft:entity", vec![0], false);
        targets.children = vec![2];
        let packet = Commands {
            nodes: vec![
                literal("msg", vec![1], false),
                targets,
                argument("message", "minecraft:message", vec![], true),
                literal("shout", vec![4], false),
                shout,
                literal("spawn", vec![], true),
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![0, 3, 5],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
            ],
            root: 6,
        };
        let d = from_packet(&packet, super::super::vanilla::dispatcher());
        let reg = crate::Registries::default();
        let signable = |command: &str| d.parse(command, &reg).signable_arguments(&d);
        assert_eq!(
            signable("msg Steve hi there @a"),
            vec![("message".to_owned(), "hi there @a".to_owned())]
        );
        assert_eq!(
            signable("shout hello"),
            vec![("text".to_owned(), "hello".to_owned())]
        );
        assert!(signable("spawn").is_empty());
        assert!(signable("unknown words").is_empty());
    }

    #[test]
    fn server_tree_becomes_a_dispatcher() {
        let local = super::super::vanilla::dispatcher();
        let d = from_packet(&packet(), local);
        assert!(matches!(d.nodes[0].kind, NodeKind::Root));
        let warp = d.find("warp").expect("warp");
        let count = d.nodes[warp].children[0];
        match &d.nodes[count].kind {
            NodeKind::Argument {
                ty: ArgType::Integer { min, max },
                ..
            } => assert_eq!((*min, *max), (1, 64)),
            other => panic!("count is {other:?}"),
        }
        assert_eq!(d.nodes[count].command, Some(SERVER_COMMAND));
        // `give <targets>` is vanilla's: it keeps the client's type.
        let give = d.find("give").expect("give");
        let targets = d.nodes[give].children[0];
        assert!(matches!(
            d.nodes[targets].kind,
            NodeKind::Argument {
                ty: ArgType::Entity {
                    single: false,
                    players: true
                },
                ..
            }
        ));
    }

    /// A server's `time` bounds and `vec2` centring hold on the client as they do in vanilla's
    /// TimeArgument and Vec2Argument.
    #[test]
    fn server_time_bounds_and_uncentred_vec2_hold() {
        let reg = crate::Registries::default();
        let id = |name: &str| ARGUMENT_TYPES.iter().position(|p| *p == name).unwrap() as i32;
        // Both bounds present (flags 3): min 0, max 20.
        let time = argument_type(id("minecraft:time"), &[3, 0, 0, 0, 0, 0, 0, 0, 20]);
        let parse = |ty: &ArgType, text: &str| ty.parse(&mut crate::Reader::new(text), &reg);
        assert!(matches!(parse(&time, "20t"), Ok(crate::Arg::Int(20))));
        assert_eq!(
            parse(&time, "21t").map(|_| ()).unwrap_err().key,
            "argument.time.tick_count_too_high"
        );
        let xz = |center: u8| match parse(&argument_type(id("minecraft:vec2"), &[center]), "1 2") {
            Ok(crate::Arg::Coords(crate::args::Coordinates::World([x, _, z]))) => {
                (x.value, z.value)
            }
            _ => panic!("vec2 did not parse"),
        };
        assert_eq!(xz(0), (1.0, 2.0));
        assert_eq!(xz(1), (1.5, 2.5));
    }

    #[test]
    fn every_argument_type_decodes() {
        for (id, name) in ARGUMENT_TYPES.iter().enumerate() {
            let mut w = Writer::new();
            match *name {
                "minecraft:integer" | "minecraft:long" | "minecraft:float" | "minecraft:double" => {
                    w.u8(0)
                }
                "minecraft:entity" | "minecraft:score_holder" => w.u8(1),
                "minecraft:time" => {
                    w.u8(1);
                    w.i32(0);
                }
                n if ArgumentProperties::uses_context(n) => w.varint(6),
                "minecraft:vec2" | "minecraft:vec3" => w.bool(true),
                "minecraft:pattern" => {
                    w.string(".*");
                    w.bool(false);
                }
                n if n.starts_with("minecraft:resource") && n != "minecraft:resource_location" => {
                    w.string("minecraft:item")
                }
                _ => {}
            }
            let mut r = Reader::new(&w.data);
            ArgumentProperties::read(&mut r, id as i32).unwrap();
            assert_eq!(r.remaining(), 0, "{name}");
            let _ = argument_type(id as i32, &w.data);
        }
    }

    #[test]
    fn a_servers_long_argument_is_a_long_on_the_client() {
        let mut props = Writer::new();
        props.u8(3);
        props.i64(-5);
        props.i64(9_000_000_000);
        let packet = Commands {
            nodes: vec![
                CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: vec![1],
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                },
                literal("big", vec![2], false),
                argument("n", "minecraft:long", props.data, true),
            ],
            root: 0,
        };
        let d = from_packet(&packet, &Dispatcher::new());
        let reg = crate::Registries::default();
        let parsed = d.parse("big 9000000000", &reg);
        let (ctx, _) = parsed.executable().unwrap();
        assert_eq!(ctx.get("n"), Some(&crate::Arg::Long(9_000_000_000)));
        assert!(
            d.parse("big 1.5", &reg).executable().is_err(),
            "the wire long argument must not accept fractional numbers"
        );
        assert!(d.parse("big 9000000001", &reg).executable().is_err());
        assert!(d.parse("big -6", &reg).executable().is_err());
    }
}
