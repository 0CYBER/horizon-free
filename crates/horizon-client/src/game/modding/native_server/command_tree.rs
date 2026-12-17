//! Native command usage parsing, report-tree construction, and dispatcher registration.
use super::argument_kinds::{
    self, CommandArguments, TOKEN, UNCENTERED, argument_type, bounded_parser, int_bounds_json,
    long_bounds_json, parser, resource_or_tag_parser, resource_parser,
};
use horizon_client::command::Dispatcher;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// The report's name of an operator level (`commands.json`'s `permissions`).
const LEVELS: [&str; 5] = ["", "moderators", "gamemasters", "admins", "owners"];

/// One parsed word of a usage: its key in the tree and its node, without children.
pub(super) fn usage_nodes(
    usage: &str,
    custom: &CommandArguments,
) -> Result<Vec<(String, Value, bool)>, String> {
    let mut out = Vec::new();
    let mut optional_seen = false;
    let mut greedy_seen = false;
    for (index, word) in usage.split_whitespace().enumerate() {
        if greedy_seen {
            return Err(format!("`{usage}`: a text argument must be last"));
        }
        let (inner, optional) = if let Some(w) = word.strip_prefix('<') {
            (w.strip_suffix('>'), false)
        } else if let Some(w) = word.strip_prefix('[') {
            (w.strip_suffix(']'), true)
        } else {
            if optional_seen {
                return Err(format!("`{usage}`: `{word}` follows an optional argument"));
            }
            if !argument_kinds::command_word(word, index == 0) {
                return Err(format!("`{usage}`: `{word}` is not a command word"));
            }
            out.push((word.to_owned(), json!({"type": "literal"}), false));
            continue;
        };
        let Some((name, kind)) = inner.and_then(|w| w.split_once(':')) else {
            return Err(format!("`{usage}`: `{word}` is not `<name:kind>`"));
        };
        if optional_seen && !optional {
            return Err(format!("`{usage}`: `{word}` follows an optional argument"));
        }
        let resource = kind
            .strip_prefix("resource:")
            .map(|registry| resource_parser(registry).map_err(|e| format!("`{usage}`: {e}")))
            .or_else(|| {
                kind.strip_prefix("resource_or_tag:").map(|registry| {
                    resource_or_tag_parser(registry).map_err(|e| format!("`{usage}`: {e}"))
                })
            })
            .transpose()?;
        let bounded = match resource {
            Some(_) => None,
            None => bounded_parser(kind)
                .map(|r| r.map_err(|e| format!("`{usage}`: {e}")))
                .transpose()?,
        };
        let builtin = resource
            .or(bounded)
            .or_else(|| parser(kind).map(|(parser, properties, _)| (parser, properties)));
        let mut token = false;
        let (parser, properties, greedy, custom) = match builtin {
            Some((parser, properties)) => (parser, properties, kind == "text", None),
            None => {
                // `token:<id>` reads the registered type `<id>` as one space-free token.
                // A type registered under the full `token:...` id keeps it.
                let (kind, as_token) = match kind.strip_prefix("token:") {
                    Some(id) if !custom.contains_key(kind) => (id, true),
                    _ => (kind, false),
                };
                let Some(argument) = custom.get(kind) else {
                    return Err(format!("`{usage}`: unknown kind `{kind}`"));
                };
                let (wire_parser, properties, greedy) = match std::panic::catch_unwind(
                    std::panic::AssertUnwindSafe(|| argument.kind()),
                )
                .map_err(|_| format!("`{usage}`: argument type `{kind}` panicked"))?
                {
                    // The wire says `word`: a client that does not know the type parses one
                    // word, and the node's `token` marker (below) makes the server read a token.
                    mod_api::CommandArgumentKind::Word => {
                        token = as_token;
                        ("brigadier:string", json!({"type": "word"}), false)
                    }
                    mod_api::CommandArgumentKind::Greedy if as_token => {
                        return Err(format!(
                            "`{usage}`: `token:{kind}` needs a Word type, `{kind}` takes the rest of the line"
                        ));
                    }
                    mod_api::CommandArgumentKind::Greedy => {
                        ("brigadier:string", json!({"type": "greedy"}), true)
                    }
                    mod_api::CommandArgumentKind::Quotable if as_token => {
                        return Err(format!(
                            "`{usage}`: `token:{kind}` needs a Word type, `{kind}` takes a quoted phrase"
                        ));
                    }
                    mod_api::CommandArgumentKind::Quotable => {
                        ("brigadier:string", json!({"type": "phrase"}), false)
                    }
                    mod_api::CommandArgumentKind::Id if as_token => {
                        return Err(format!(
                            "`{usage}`: `token:{kind}` needs a Word type, `{kind}` takes an identifier"
                        ));
                    }
                    mod_api::CommandArgumentKind::Id => {
                        ("minecraft:resource_location", Value::Null, false)
                    }
                    mod_api::CommandArgumentKind::Integer { .. } if as_token => {
                        return Err(format!(
                            "`{usage}`: `token:{kind}` needs a Word type, `{kind}` is an integer"
                        ));
                    }
                    mod_api::CommandArgumentKind::Integer { min, max } => {
                        let properties = int_bounds_json(min, max).map_err(|e| {
                            format!("`{usage}`: argument type `{kind}` has invalid bounds: {e}")
                        })?;
                        ("brigadier:integer", properties, false)
                    }
                    mod_api::CommandArgumentKind::Long { .. } if as_token => {
                        return Err(format!(
                            "`{usage}`: `token:{kind}` needs a Word type, `{kind}` is a long"
                        ));
                    }
                    mod_api::CommandArgumentKind::Long { min, max } => {
                        let properties = long_bounds_json(min, max).map_err(|e| {
                            format!("`{usage}`: argument type `{kind}` has invalid bounds: {e}")
                        })?;
                        ("brigadier:long", properties, false)
                    }
                    _ => {
                        return Err(format!(
                            "`{usage}`: argument type `{kind}` uses a kind this build cannot read"
                        ));
                    }
                };
                (wire_parser, properties, greedy, Some(kind))
            }
        };
        optional_seen |= optional;
        greedy_seen |= greedy;
        let mut node = json!({"type": "argument", "parser": parser});
        if !properties.is_null() {
            node["properties"] = properties;
        }
        if matches!(kind, "vec3_uncentered" | "vec2_uncentered") {
            node[UNCENTERED] = true.into();
        }
        // A registered type goes out as a Brigadier string an unmodded client can read; it, the
        // free `id`, which has no list of its own, and `player_name`, which completes names but no
        // selectors, ask the server (the mods' `tab_complete`).
        if custom.is_some() || kind == "id" || kind == "player_name" {
            if let Some(id) = custom {
                node["custom_argument"] = id.into();
            }
            if token {
                node[TOKEN] = true.into();
            }
            node["suggestions"] = "minecraft:ask_server".into();
        }
        out.push((name.to_owned(), node, optional));
    }
    if out.first().is_none_or(|n| n.1["type"] != "literal") {
        return Err(format!("`{usage}`: a command starts with its name"));
    }
    Ok(out)
}

/// Whether the node at `index` of a usage's nodes (`usage_nodes`) ends a runnable path: nothing
/// follows it, or only optional nodes do. The command tree and the permission gate both ask it of
/// the same nodes, so a gated path is the very path the tree makes executable.
pub(super) fn runs_at(nodes: &[(String, Value, bool)], index: usize) -> bool {
    nodes.get(index + 1).is_none_or(|next| next.2)
}

/// How mod command usages interact with an existing command tree.
pub(super) enum BaseTree<'a> {
    /// Reject any usage whose root matches `is_reserved` (used for client chat commands so a
    /// client command never shadows a server root).
    Reserved(&'a dyn Fn(&str) -> bool),
    /// Merge usages under vanilla roots into `dispatcher`, refusing session tools and `reserved`
    /// roots. Roots in `taken` (`replace_vanilla_commands`) replace vanilla's root wholesale.
    Merged {
        dispatcher: &'a Dispatcher,
        taken: &'a HashMap<String, &'static str>,
        reserved: &'a dyn Fn(&str) -> bool,
    },
}

/// Native mods' commands as a root in the commands report's format
/// (`lan::commands`, which sends each player what their level allows), and
/// each command's traversal level: the lowest of its usages. A node is runnable where
/// only optional arguments follow it, at the lowest level of those executable usages.
/// A command vanilla has (`vanilla`
/// answers) or a usage that doesn't parse is left out, with why.
pub(in super::super) fn command_tree(
    commands: &[mod_api::Command],
    vanilla: impl Fn(&str) -> bool,
    custom: &CommandArguments,
) -> (Value, HashMap<String, u8>, Vec<String>) {
    let (tree, levels, problems, _) = command_tree_accepting(commands, vanilla, custom);
    (tree, levels, problems)
}

/// [`command_tree`], and the indexes in `commands` of the usages it left out.
pub(super) fn command_tree_accepting(
    commands: &[mod_api::Command],
    vanilla: impl Fn(&str) -> bool,
    custom: &CommandArguments,
) -> (Value, HashMap<String, u8>, Vec<String>, Vec<usize>) {
    command_tree_for(commands, BaseTree::Reserved(&vanilla), custom)
}

/// Build the mods' command tree against `base`: either reserving names (`BaseTree::Reserved`) or
/// merging literal branches into a vanilla dispatcher (`BaseTree::Merged`).
pub(super) fn command_tree_for(
    commands: &[mod_api::Command],
    base: BaseTree<'_>,
    custom: &CommandArguments,
) -> (Value, HashMap<String, u8>, Vec<String>, Vec<usize>) {
    let mut root: Map<String, Value> = Map::new();
    let mut levels: HashMap<String, u8> = HashMap::new();
    let mut problems = Vec::new();
    let mut rejected = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let nodes = match usage_nodes(&command.usage, custom) {
            Ok(n) => n,
            Err(e) => {
                problems.push(e);
                rejected.push(index);
                continue;
            }
        };
        let root_name = &nodes[0].0;
        let (merged_into_vanilla, replaces_vanilla) = match base {
            BaseTree::Reserved(vanilla) => {
                if vanilla(root_name) {
                    problems.push(format!("`{}`: vanilla has /{root_name}", command.usage));
                    rejected.push(index);
                    continue;
                }
                (false, false)
            }
            BaseTree::Merged {
                dispatcher,
                taken,
                reserved,
            } => {
                if horizon_client::command::vanilla::is_session_tool(root_name)
                    || reserved(root_name)
                {
                    problems.push(format!("`{}`: /{root_name} is reserved", command.usage));
                    rejected.push(index);
                    continue;
                }
                if taken.contains_key(root_name) {
                    (false, true)
                } else if let Some(mut current) = dispatcher.find(root_name) {
                    let mut clash = None;
                    for (i, (name, node, _)) in nodes.iter().enumerate() {
                        if i > 0 {
                            let parent = &dispatcher.nodes[current];
                            if parent.redirect.is_some() {
                                clash = Some(name);
                                break;
                            }
                            let Some(&child) = dispatcher.nodes[current]
                                .children
                                .iter()
                                .find(|&&c| dispatcher.nodes[c].name() == name)
                            else {
                                // Brigadier prefers a literal over all argument siblings, even
                                // when the remainder of that literal's path cannot parse.
                                if parent.children.iter().any(|&c| {
                                    matches!(
                                        dispatcher.nodes[c].kind,
                                        horizon_client::command::NodeKind::Argument { .. }
                                    )
                                }) {
                                    clash = Some(name);
                                }
                                break;
                            };
                            let vanilla_is_literal = matches!(
                                dispatcher.nodes[child].kind,
                                horizon_client::command::NodeKind::Literal(_)
                            );
                            let mod_is_literal = node["type"] == "literal";
                            if !vanilla_is_literal || !mod_is_literal {
                                clash = Some(name);
                                break;
                            }
                            current = child;
                        }
                        if runs_at(&nodes, i)
                            && (dispatcher.nodes[current].command.is_some()
                                || dispatcher.nodes[current].redirect.is_some())
                        {
                            clash = Some(name);
                            break;
                        }
                    }
                    if let Some(name) = clash {
                        problems.push(format!(
                            "`{}`: `{name}` clashes with a vanilla node",
                            command.usage
                        ));
                        rejected.push(index);
                        continue;
                    }
                    (true, false)
                } else {
                    (false, false)
                }
            }
        };
        // A rejected usage must not open an earlier executable prefix or lower its level.
        let mut children = &root;
        let mut conflict = None;
        for (name, node, _) in &nodes {
            let Some(entry) = children.get(name) else {
                break;
            };
            // `word` and `text` share a parser; their properties tell them apart, and a custom
            // kind shares the word (or greedy) properties with them.
            if entry["type"] != node["type"]
                || entry["parser"] != node["parser"]
                || entry["properties"] != node["properties"]
                || entry["custom_argument"] != node["custom_argument"]
                || entry[UNCENTERED] != node[UNCENTERED]
                || entry[TOKEN] != node[TOKEN]
            {
                conflict = Some(name);
                break;
            }
            children = entry["children"]
                .as_object()
                .expect("working tree children");
        }
        if let Some(name) = conflict {
            problems.push(format!(
                "`{}`: `{name}` is another kind in an earlier usage",
                command.usage
            ));
            rejected.push(index);
            continue;
        }
        let mut children = &mut root;
        for (i, (name, node, _)) in nodes.iter().enumerate() {
            let runnable = runs_at(&nodes, i);
            let entry = children.entry(name.clone()).or_insert_with(|| {
                let mut n = node.clone();
                n["executable"] = false.into();
                n["level"] = 4.into();
                if i == 0 && replaces_vanilla {
                    n["replace_vanilla"] = true.into();
                }
                n
            });
            if runnable {
                entry["executable"] = true.into();
                let level = entry["execution_level"]
                    .as_u64()
                    .unwrap_or(4)
                    .min(command.level.into());
                entry["execution_level"] = level.into();
            }
            let level = entry["level"]
                .as_u64()
                .unwrap_or(4)
                .min(command.level.into());
            entry["level"] = level.into();
            if !entry["children"].is_object() {
                entry["children"] = Value::Object(Map::new());
            }
            children = entry["children"].as_object_mut().expect("made above");
        }
        if !merged_into_vanilla {
            let level = levels.entry(nodes[0].0.clone()).or_insert(4);
            *level = (*level).min(command.level);
        }
    }
    let mut root = Value::Object(root);
    finish(&mut root);
    let tree = if root.as_object().is_none_or(Map::is_empty) {
        Value::Null
    } else {
        json!({"type": "root", "children": root})
    };
    (tree, levels, problems, rejected)
}

/// Turns the working `level` into the report's `permissions`, and drops empty child lists.
fn finish(children: &mut Value) {
    let Some(map) = children.as_object_mut() else {
        return;
    };
    for node in map.values_mut() {
        let level = node["level"].as_u64().unwrap_or(0) as usize;
        let object = node.as_object_mut().expect("a node");
        object.remove("level");
        if level > 0 {
            object.insert(
                "permissions".into(),
                json!({"type": "require", "permission": {"level": LEVELS[level.min(4)]}}),
            );
        }
        if object
            .get("children")
            .is_some_and(|c| c.as_object().is_some_and(Map::is_empty))
        {
            object.remove("children");
        } else if let Some(c) = object.get_mut("children") {
            finish(c);
        }
    }
}

/// Add the already validated native report tree to the server's dispatcher.
pub(in super::super) fn register_dispatcher(
    dispatcher: &mut Dispatcher,
    tree: &Value,
    handler: &'static str,
    arguments: &CommandArguments,
) {
    fn add(
        dispatcher: &mut Dispatcher,
        parent: usize,
        children: &Map<String, Value>,
        handler: &'static str,
        arguments: &CommandArguments,
    ) {
        for (name, node) in children {
            let prev_len = dispatcher.nodes.len();
            let id = if node["type"] == "literal" {
                dispatcher.literal(parent, name)
            } else {
                dispatcher.argument(parent, name, argument_type(node, arguments))
            };
            // An existing vanilla node keeps its own traversal requirement.
            if dispatcher.nodes.len() > prev_len {
                let level = node["permissions"]["permission"]["level"]
                    .as_str()
                    .and_then(|level| LEVELS.iter().position(|known| *known == level))
                    .unwrap_or(0) as u8;
                dispatcher.requires(id, level);
            }
            if node["executable"] == true {
                dispatcher.executes(id, handler);
                dispatcher.requires_execution(
                    id,
                    node["execution_level"]
                        .as_u64()
                        .expect("runnable usage level") as u8,
                );
            }
            if let Some(children) = node["children"].as_object() {
                add(dispatcher, id, children, handler, arguments);
            }
        }
    }
    if let Some(children) = tree["children"].as_object() {
        add(dispatcher, 0, children, handler, arguments);
    }
}
