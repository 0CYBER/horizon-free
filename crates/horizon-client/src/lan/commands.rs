//! The command tree players receive (Commands.sendCommands and
//! ClientboundCommandsPacket): vanilla's tree from the data generator's
//! commands report, cut down to the nodes the player's permission level may
//! use and the commands of the server kind (dedicated servers have `op`,
//! `ban`, `stop` ...; an integrated server `publish`), numbered breadth first
//! as vanilla does, with the argument parsers' network properties and the
//! custom suggestion providers (`command_suggestions`). The report sorts each
//! node's children; the tree keeps vanilla's registration order
//! (`command_order`).
use super::{command_order::ORDER, command_suggestions::SUGGESTIONS};
use horizon_protocol::{
    buf::Writer,
    packets::play::{CommandNode, Commands, NodeSuggestions},
    registry::Builtin,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::OnceLock,
};

/// Commands.CommandSelection: registered only on dedicated servers.
const DEDICATED_ONLY: &[&str] = &[
    "ban",
    "ban-ip",
    "banlist",
    "deop",
    "op",
    "pardon",
    "pardon-ip",
    "perf",
    "save-all",
    "save-off",
    "save-on",
    "setidletimeout",
    "stop",
    "transfer",
    "whitelist",
];
/// Registered only on integrated servers.
const INTEGRATED_ONLY: &[&str] = &["publish", "unpublish"];
/// Commands that check permissions only on dedicated servers
/// (`checkPermissions` in SeedCommand and VersionCommand).
const OPEN_WHEN_INTEGRATED: &[&str] = &["seed", "version"];
pub struct CommandTree {
    /// commands.json as text: a packet parses it, since the parsed tree is
    /// several times its size and only a join or a permission change reads it.
    report: Box<str>,
    /// The names of the report's root commands.
    roots: HashSet<String>,
}

/// Extend mod commands with game-session tooling, never vanilla's parity tree.
pub(super) fn with_session_tools(extra: &Value) -> Value {
    use crate::command::vanilla::{MODPROFILE_ACTIONS, MODPROFILE_PERMISSION};
    let children: serde_json::Map<_, _> = MODPROFILE_ACTIONS
        .into_iter()
        .map(|(name, _)| {
            (
                name.to_owned(),
                serde_json::json!({"type":"literal", "executable":true}),
            )
        })
        .collect();
    let mut root = extra.clone();
    root["children"]["modprofile"] = serde_json::json!({
        "type":"literal", "permissions":{"permission":{"level":MODPROFILE_PERMISSION.1}},
        "children": children
    });
    root
}

/// Advertise `/anticheat` to the moderators who may use it.
pub(super) fn with_anticheat_tools(extra: &mut Value, level: u8) {
    extra["children"]["anticheat"] = serde_json::json!({
        "type": "literal",
        "permissions": {"permission": {"level": level}},
        "children": {
            "top": {"type": "literal", "executable": true, "children": {
                "minutes": {"type": "argument", "parser": "brigadier:integer",
                            "properties": {"min": 1, "max": 60}, "executable": true}
            }},
            "alerts": {"type": "literal", "children": {
                "on": {"type": "literal", "executable": true},
                "off": {"type": "literal", "executable": true}
            }},
            "status": {"type": "literal", "executable": true},
            "cases": {"type": "literal", "executable": true, "children": {
                "check": {"type": "argument", "parser": "brigadier:string",
                          "properties": {"type": "word"}, "executable": true}
            }},
            "case": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:integer",
                       "properties": {"min": 1}, "executable": true}
            }},
            "history": {"type": "literal", "children": {
                "player": {"type": "argument", "parser": "brigadier:string",
                           "properties": {"type": "word"}, "executable": true}
            }},
            "spectate": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:integer",
                       "properties": {"min": 1}, "executable": true}
            }},
            "label": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:integer",
                       "properties": {"min": 1}, "children": {
                    "decision": {"type": "argument", "parser": "brigadier:string",
                                 "properties": {"type": "word"}, "executable": true, "children": {
                        "note": {"type": "argument", "parser": "brigadier:string",
                                 "properties": {"type": "greedy"}, "executable": true}
                    }}
                }}
            }}
        }
    });
}

/// Advertise forensic tools only when the server has a provenance sink.
pub(super) fn with_provenance_tools(extra: &mut Value, level: u8, quarantine: bool) {
    extra["children"]["antidupe"] = serde_json::json!({
        "type": "literal",
        "permissions": {"permission": {"level": level}},
        "children": {
            "status": {"type": "literal", "executable": true},
            "trace": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:string",
                       "properties": {"type": "word"}, "executable": true}
            }},
            "quarantine": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:string",
                       "properties": {"type": "word"}, "executable": true}
            }},
            "release": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "brigadier:string",
                       "properties": {"type": "word"}, "executable": true}
            }},
            "alerts": {"type": "literal", "executable": true, "children": {
                "limit": {"type": "argument", "parser": "brigadier:integer",
                          "properties": {"min": 1}, "executable": true}
            }}
        }
    });
    if !quarantine && let Some(children) = extra["children"]["antidupe"]["children"].as_object_mut()
    {
        children.remove("quarantine");
        children.remove("release");
    }
}

/// A node of the filtered tree.
struct Node {
    name: String,
    kind: u8,
    executable: bool,
    restricted: bool,
    children: Vec<usize>,
    redirect: Option<Vec<String>>,
    parser: Option<(String, Value)>,
    suggestions: Option<NodeSuggestions>,
}

/// PermissionLevel names in the report's requirements.
fn required_level(node: &Value) -> u8 {
    let permission = &node["permissions"]["permission"]["level"];
    if let Some(level) = permission.as_u64() {
        return u8::try_from(level).unwrap_or(u8::MAX);
    }
    match permission.as_str() {
        Some("moderators") => 1,
        Some("gamemasters") => 2,
        Some("admins") => 3,
        Some("owners") => 4,
        _ => 0,
    }
}

impl CommandTree {
    /// commands.json next to registries.json (the data generator's reports).
    pub fn load(resources: &Path) -> Option<Self> {
        let dir = Builtin::find(resources)?.parent()?.to_path_buf();
        let text = std::fs::read_to_string(dir.join("commands.json")).ok()?;
        Self::parse(text)
    }

    fn parse(report: String) -> Option<Self> {
        let root: Value = serde_json::from_str(&report).ok()?;
        let roots = root["children"]
            .as_object()
            .map(|children| children.keys().cloned().collect())
            .unwrap_or_default();
        Some(Self {
            report: report.into_boxed_str(),
            roots,
        })
    }

    /// The tree of a test's own report.
    #[cfg(test)]
    pub(crate) fn from_report(report: Value) -> Self {
        Self::parse(report.to_string()).unwrap_or_else(|| unreachable!("a Value writes JSON"))
    }

    /// Whether vanilla has a command of this name.
    pub fn has(&self, name: &str) -> bool {
        self.roots.contains(name)
    }

    /// The ClientboundCommandsPacket for a player with `level` permissions.
    pub fn packet(&self, level: u8, dedicated: bool, builtin: &Builtin) -> Commands {
        self.packet_with(level, dedicated, builtin, &Value::Null)
    }

    /// [`CommandTree::packet`] with more commands after vanilla's: `extra`
    /// is a root in the report's format (server mods' commands).
    pub fn packet_with(
        &self,
        level: u8,
        dedicated: bool,
        builtin: &Builtin,
        extra: &Value,
    ) -> Commands {
        self.packet_with_features(
            level,
            dedicated,
            builtin,
            extra,
            &[],
            &crate::gamerules::rule_registry(),
        )
    }

    pub fn packet_with_features(
        &self,
        level: u8,
        dedicated: bool,
        builtin: &Builtin,
        extra: &Value,
        features: &[String],
        registry: &crate::gamerules::RuleRegistry,
    ) -> Commands {
        let minecart_improvements = features
            .iter()
            .any(|f| f == crate::gamerules::MINECART_IMPROVEMENTS);
        let mut nodes = vec![Node {
            name: String::new(),
            kind: 0,
            executable: false,
            restricted: false,
            children: Vec::new(),
            redirect: None,
            parser: None,
            suggestions: None,
        }];
        let suggestions: HashMap<&str, (&'static str, &'static [&'static str])> = SUGGESTIONS
            .iter()
            .map(|&(path, name, values)| (path, (name, values)))
            .collect();
        let mut paths: HashMap<Vec<String>, usize> = HashMap::new();
        paths.insert(Vec::new(), 0);
        let horizon = if crate::command::vanilla::game_dispatcher()
            .find("pregen")
            .is_some()
        {
            crate::pregen::command_tree()
        } else {
            Value::Null
        };
        // `parse` has read this text.
        let mut root: Value = serde_json::from_str(&self.report).unwrap_or_default();
        if let Some(gamerule) = root.get_mut("children").and_then(|c| c.get_mut("gamerule")) {
            let mut rules = serde_json::Map::new();
            for rule in registry.available_rules(minecart_improvements) {
                let value = match rule.default {
                    crate::gamerules::Value::Bool(_) => {
                        serde_json::json!({"type": "argument", "argument": {"type": "minecraft:bool"}, "executable": true})
                    }
                    crate::gamerules::Value::Int(_) => {
                        let mut argument = serde_json::Map::new();
                        argument.insert("type".into(), "minecraft:integer".into());
                        if rule.min != i32::MIN {
                            argument.insert("min".into(), rule.min.into());
                        }
                        if rule.max != i32::MAX {
                            argument.insert("max".into(), rule.max.into());
                        }
                        serde_json::json!({"type": "argument", "argument": argument, "executable": true})
                    }
                };
                for name in
                    std::iter::once(rule.name.as_str()).chain(rule.name.strip_prefix("minecraft:"))
                {
                    rules.insert(name.to_owned(), serde_json::json!({"type":"literal", "executable": true, "children": {"value": value}}));
                }
            }
            gamerule["children"] = Value::Object(rules);
        }
        // Step 1: drop vanilla roots belonging only to the other server kind (Commands.CommandSelection)
        // before merging mod commands, so a mod registering e.g. `/stop` on an integrated server is
        // treated as a mod command rather than merged into a dropped vanilla root.
        if let Some(children) = root.get_mut("children").and_then(Value::as_object_mut) {
            children.retain(|name, _| {
                !(dedicated && INTEGRATED_ONLY.contains(&name.as_str())
                    || !dedicated && DEDICATED_ONLY.contains(&name.as_str()))
            });
        }
        // Step 2: merge mod commands into the report tree (replacing vanilla's root and its
        // aliases when a dedicated server mod took the root over via `replace_vanilla_commands`).
        add_mod_commands(&mut root, extra);
        for root in [&root, &horizon] {
            fill(
                root,
                0,
                &mut Vec::new(),
                level,
                dedicated,
                &suggestions,
                &mut nodes,
                &mut paths,
            );
        }
        // enumerateNodes: breadth first from the root, each node's children
        // (in registration order) then its redirect target.
        let mut ids = vec![None; nodes.len()];
        let mut order = Vec::new();
        let mut queue = VecDeque::from([0usize]);
        while let Some(n) = queue.pop_front() {
            if ids[n].is_some() {
                continue;
            }
            ids[n] = Some(order.len() as i32);
            order.push(n);
            queue.extend(nodes[n].children.iter().copied());
            if let Some(target) = nodes[n].redirect.as_ref().and_then(|p| paths.get(p)) {
                queue.push_back(*target);
            }
        }
        let argument_types = builtin.get("minecraft:command_argument_type");
        let out = order
            .iter()
            .map(|&n| {
                let node = &nodes[n];
                CommandNode {
                    kind: node.kind,
                    executable: node.executable,
                    restricted: node.restricted,
                    children: node.children.iter().filter_map(|c| ids[*c]).collect(),
                    redirect: node
                        .redirect
                        .as_ref()
                        .and_then(|p| paths.get(p))
                        .and_then(|t| ids[*t]),
                    name: node.name.clone(),
                    parser: node.parser.as_ref().map(|(parser, props)| {
                        let id = argument_types.and_then(|t| t.id(parser)).unwrap_or(0);
                        let bytes =
                            if horizon_protocol::packets::play::ArgumentProperties::uses_context(
                                parser,
                            ) {
                                let context = props["context"]
                                    .as_str()
                                    .and_then(|key| {
                                        builtin.get("minecraft:context_key_set")?.id(key)
                                    })
                                    .unwrap_or(0);
                                let mut w = Writer::new();
                                w.varint(context);
                                w.data
                            } else {
                                properties(parser, props)
                            };
                        (id, bytes)
                    }),
                    suggestions: node.suggestions.clone(),
                }
            })
            .collect();
        Commands {
            nodes: out,
            root: 0,
        }
    }
}

/// Merge mod commands from `extra` into the report tree `root`.
///
/// A mod root marked `"replace_vanilla": true` (from `replace_vanilla_commands`) removes vanilla's
/// root and its aliases first, replacing them wholesale. Otherwise, a mod root whose name matches
/// a vanilla root merges its children into vanilla's node while keeping vanilla's type,
/// permissions, and suggestions.
fn add_mod_commands(root: &mut Value, extra: &Value) {
    let Some(mods) = extra.get("children").and_then(Value::as_object) else {
        return;
    };
    if mods.is_empty() {
        return;
    }
    if !root.is_object() {
        *root = serde_json::json!({"type": "root", "children": {}});
    }
    if !root["children"].is_object() {
        root["children"] = Value::Object(serde_json::Map::new());
    }
    let children = root["children"].as_object_mut().expect("children object");
    // Drop vanilla roots (and their aliases) that a dedicated server mod replaced wholesale.
    let replaced: Vec<&str> = mods
        .iter()
        .filter_map(|(name, node)| (node["replace_vanilla"] == true).then_some(name.as_str()))
        .collect();
    if !replaced.is_empty() {
        children.retain(|name, node| {
            let alias_of = node
                .get("redirect")
                .and_then(|path| path.get(0))
                .and_then(Value::as_str);
            !replaced.contains(&name.as_str())
                && !alias_of.is_some_and(|target| replaced.contains(&target))
        });
    }
    for (name, mod_node) in mods {
        match children.get_mut(name) {
            Some(vanilla_node) => merge_node(vanilla_node, mod_node),
            None => {
                children.insert(name.clone(), mod_node.clone());
            }
        }
    }
}

/// Merge `source` (a mod node) into `target` (an existing vanilla node): `target` keeps its type,
/// parser, properties, permissions, suggestions, and redirect; an executable mod node sets
/// `executable` and `execution_level`; children are merged recursively.
fn merge_node(target: &mut Value, source: &Value) {
    if source["executable"] == true {
        target["executable"] = true.into();
        if let Some(level) = source.get("execution_level") {
            target["execution_level"] = level.clone();
        }
    }
    let Some(src_children) = source.get("children").and_then(Value::as_object) else {
        return;
    };
    if src_children.is_empty() {
        return;
    }
    if !target["children"].is_object() {
        target["children"] = Value::Object(serde_json::Map::new());
    }
    let dst_children = target["children"].as_object_mut().expect("children object");
    for (name, src_child) in src_children {
        match dst_children.get_mut(name) {
            Some(dst_child) => merge_node(dst_child, src_child),
            None => {
                dst_children.insert(name.clone(), src_child.clone());
            }
        }
    }
}

/// Commands.fillUsableCommands over the report: the children the source may use.
fn fill(
    source: &Value,
    target: usize,
    path: &mut Vec<String>,
    level: u8,
    dedicated: bool,
    suggestions: &HashMap<&str, (&'static str, &'static [&'static str])>,
    nodes: &mut Vec<Node>,
    paths: &mut HashMap<Vec<String>, usize>,
) {
    let Some(children) = source["children"].as_object() else {
        return;
    };
    let mut names: Vec<&String> = children.keys().collect();
    names.sort();
    // Vanilla's registration order; names it doesn't list (the game rules,
    // registered in an identity-hashed order) keep the report's.
    static ORDERS: OnceLock<HashMap<&str, Vec<&str>>> = OnceLock::new();
    let orders = ORDERS.get_or_init(|| {
        ORDER
            .iter()
            .map(|(path, names)| (*path, names.split(' ').collect()))
            .collect()
    });
    if let Some(order) = orders.get(path.join(" ").as_str()) {
        names.sort_by_key(|n| order.iter().position(|o| o == n).unwrap_or(order.len()));
    }
    for name in names {
        let child = &children[name];
        let required =
            if path.is_empty() && !dedicated && OPEN_WHEN_INTEGRATED.contains(&name.as_str()) {
                0
            } else {
                required_level(child)
            };
        if required > level {
            continue;
        }
        path.push(name.clone());
        let argument = child["type"] == "argument";
        let index = nodes.len();
        nodes.push(Node {
            name: name.clone(),
            kind: if argument { 2 } else { 1 },
            executable: child["executable"].as_bool().unwrap_or(false)
                && child["execution_level"].as_u64().unwrap_or(0) <= u64::from(level),
            restricted: required > 0,
            children: Vec::new(),
            redirect: redirect(child),
            parser: argument.then(|| {
                let report = argument_report(child);
                (
                    report["type"].as_str().unwrap_or_default().to_owned(),
                    report,
                )
            }),
            suggestions: if argument {
                // A mod's argument type the client does not know asks the server, like a vanilla
                // argument whose provider is `ask_server`; vanilla's own providers are the
                // static table by path.
                child["suggestions"]
                    .as_str()
                    .map(|name| NodeSuggestions::Provider(name.to_owned()))
                    .or_else(|| {
                        (child["parser"] == "minecraft:resource_key")
                            .then_some(NodeSuggestions::ask_server())
                    })
                    .or_else(|| {
                        suggestions
                            .get(path.join(" ").as_str())
                            .map(|&(name, values)| {
                                if name == "minecraft:literal" {
                                    NodeSuggestions::Literal(
                                        values.iter().map(|v| (*v).to_owned()).collect(),
                                    )
                                } else {
                                    NodeSuggestions::Provider(name.to_owned())
                                }
                            })
                    })
            } else {
                None
            },
        });
        nodes[target].children.push(index);
        paths.insert(path.clone(), index);
        fill(
            child,
            index,
            path,
            level,
            dedicated,
            suggestions,
            nodes,
            paths,
        );
        path.pop();
    }
}

/// A node's 26.4 argument report. Native mods' trees (`native_server`) keep the shape of 26.3's
/// report, `parser` and `properties` with 26.3's names, which this reads into 26.4's: one string
/// type per kind, the entity and score holder flags as booleans, the centring of `vec2` and
/// `vec3`, and `resource_key`, which 26.4 no longer has, as an identifier whose values the
/// server completes (a vanilla client would refuse a `resource` of a registry it was not sent).
fn argument_report(child: &Value) -> Value {
    if child.get("argument").is_some() {
        return child["argument"].clone();
    }
    let p = &child["properties"];
    let mut report = p.as_object().cloned().unwrap_or_default();
    let kind = match child["parser"].as_str().unwrap_or_default() {
        "brigadier:string" => {
            report.remove("type");
            match p["type"].as_str() {
                Some("phrase") => "minecraft:quoted_string",
                Some("greedy") => "minecraft:greedy_string",
                _ => "minecraft:word",
            }
        }
        "brigadier:bool" => "minecraft:bool",
        "brigadier:integer" => "minecraft:integer",
        "brigadier:long" => "minecraft:long",
        "brigadier:float" => "minecraft:float",
        "brigadier:double" => "minecraft:double",
        "minecraft:entity" => {
            report.clear();
            report.insert("single_result".into(), (p["amount"] == "single").into());
            report.insert("players_only".into(), (p["type"] == "players").into());
            "minecraft:entity"
        }
        "minecraft:score_holder" => {
            report.clear();
            report.insert("multiple".into(), (p["amount"] == "multiple").into());
            "minecraft:score_holder"
        }
        "minecraft:resource_key" | "minecraft:resource_or_tag_key" => {
            report.clear();
            "minecraft:resource_location"
        }
        parser @ ("minecraft:vec2" | "minecraft:vec3") => {
            report.insert("auto_center".into(), (child["uncentered"] != true).into());
            parser
        }
        parser => parser,
    };
    report.insert("type".into(), kind.into());
    Value::Object(report)
}

/// The redirect target's path. The report leaves out redirects to the root
/// (`execute ... run`, `return run`): a node that neither runs nor leads
/// anywhere forks to the root.
fn redirect(node: &Value) -> Option<Vec<String>> {
    if let Some(path) = node["redirect"].as_array() {
        return Some(
            path.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect(),
        );
    }
    let dead_end = node["children"].as_object().is_none_or(|c| c.is_empty())
        && !node["executable"].as_bool().unwrap_or(false);
    dead_end.then(Vec::new)
}

/// ArgumentTypeInfo.serializeToNetwork for the report's properties.
fn properties(parser: &str, p: &Value) -> Vec<u8> {
    let mut w = Writer::new();
    let flags = |w: &mut Writer| {
        w.u8(u8::from(p.get("min").is_some()) | u8::from(p.get("max").is_some()) << 1);
    };
    match parser {
        "minecraft:integer" => {
            flags(&mut w);
            for key in ["min", "max"] {
                if let Some(v) = p[key].as_i64() {
                    w.i32(v as i32);
                }
            }
        }
        "minecraft:long" => {
            flags(&mut w);
            for key in ["min", "max"] {
                if let Some(v) = p[key].as_i64() {
                    w.i64(v);
                }
            }
        }
        "minecraft:float" => {
            flags(&mut w);
            for key in ["min", "max"] {
                if let Some(v) = p[key].as_f64() {
                    w.f32(v as f32);
                }
            }
        }
        "minecraft:double" => {
            flags(&mut w);
            for key in ["min", "max"] {
                if let Some(v) = p[key].as_f64() {
                    w.f64(v);
                }
            }
        }
        "minecraft:entity" => {
            let single = u8::from(p["single_result"].as_bool().unwrap_or(false));
            let players = u8::from(p["players_only"].as_bool().unwrap_or(false));
            w.u8(single | players << 1);
        }
        "minecraft:score_holder" => w.u8(u8::from(p["multiple"].as_bool().unwrap_or(false))),
        "minecraft:time" => {
            flags(&mut w);
            for key in ["min", "max"] {
                if let Some(v) = p[key].as_i64() {
                    w.i32(v as i32);
                }
            }
        }
        "minecraft:vec2" | "minecraft:vec3" => w.bool(p["auto_center"].as_bool().unwrap_or(false)),
        "minecraft:pattern" => {
            w.string(p["pattern"].as_str().unwrap_or_default());
            w.bool(false);
        }
        "minecraft:resource"
        | "minecraft:resource_key"
        | "minecraft:resource_or_tag"
        | "minecraft:resource_or_tag_key"
        | "minecraft:resource_selector" => w.string(p["registry"].as_str().unwrap_or_default()),
        _ => {}
    }
    w.data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pregen_completion_keeps_permissions_and_radius_bounds() {
        let tree = CommandTree::from_report(crate::pregen::command_tree());
        let builtin = Builtin::default();
        assert_eq!(tree.packet(0, false, &builtin).nodes.len(), 1);
        let packet = tree.packet(2, false, &builtin);
        let root = packet.nodes.iter().find(|n| n.name == "pregen").unwrap();
        assert!(root.restricted && !root.executable);
        let radius = packet.nodes.iter().find(|n| n.name == "radius").unwrap();
        assert!(radius.executable);
        assert_eq!(
            radius.parser.as_ref().unwrap().1,
            vec![3, 0, 0, 0, 0, 1, 201, 195, 128]
        );
        let shapes: Vec<_> = radius
            .children
            .iter()
            .map(|&i| packet.nodes[i as usize].name.as_str())
            .collect();
        assert_eq!(shapes, ["circle", "square"]);
        assert_eq!(
            packet
                .nodes
                .iter()
                .filter(|n| n.name == "center" && n.executable)
                .count(),
            2
        );
    }

    #[test]
    fn integer_bounds_and_entity_flags() {
        let p: Value = serde_json::from_str(r#"{"min": 1, "max": 1000}"#).unwrap();
        assert_eq!(
            properties("minecraft:integer", &p),
            vec![3, 0, 0, 0, 1, 0, 0, 3, 0xE8]
        );
        let p: Value =
            serde_json::from_str(r#"{"single_result": true, "players_only": true}"#).unwrap();
        assert_eq!(properties("minecraft:entity", &p), vec![3]);
        // The split string types carry no network properties.
        assert_eq!(properties("minecraft:word", &Value::Null), Vec::<u8>::new());
    }

    /// A mod's root of a vanilla name merges its children into vanilla's node:
    /// vanilla's existing subcommands stay (and come before the mod's), while
    /// a mod root marked `replace_vanilla` replaces vanilla's root wholesale.
    #[test]
    fn a_mods_root_merges_into_vanillas_of_its_name() {
        let report: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "time":{"type":"literal","permissions":{"type":"require","permission":{"level":"gamemasters"}},"children":{
                    "set":{"type":"literal","executable":true},
                    "add":{"type":"literal","executable":true},
                    "query":{"type":"literal","executable":true}}},
                "stop":{"type":"literal","executable":true}}}"#,
        )
        .unwrap();
        let mods: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "time":{"type":"literal","children":{
                    "season":{"type":"literal","children":{
                        "name":{"type":"argument","parser":"brigadier:string","properties":{"type":"word"},"executable":true,"execution_level":2}}}}},
                "stop":{"type":"literal","children":{"now":{"type":"literal","executable":true}}}}}"#,
        )
        .unwrap();
        let tree = CommandTree::from_report(report);
        let builtin = Builtin::default();
        // Dedicated server: `time` merges `season` after vanilla's `set`, `add`, `query`.
        let packet = tree.packet_with(4, true, &builtin, &mods);
        let times: Vec<_> = packet.nodes.iter().filter(|n| n.name == "time").collect();
        assert_eq!(times.len(), 1, "one merged `time` root");
        assert!(
            times[0].restricted,
            "vanilla's permission requirement stays"
        );
        let time_children: Vec<_> = times[0]
            .children
            .iter()
            .map(|&i| packet.nodes[i as usize].name.as_str())
            .collect();
        assert_eq!(time_children, ["set", "add", "query", "season"]);
        // Integrated server: vanilla's dedicated-only `stop` is dropped first, so the mod's
        // `stop` is kept as its own non-executable root with child `now`.
        let integrated = tree.packet_with(4, false, &builtin, &mods);
        let stop = integrated.nodes.iter().find(|n| n.name == "stop").unwrap();
        assert!(!stop.executable);
        assert!(integrated.nodes.iter().any(|n| n.name == "now"));
    }

    /// A dedicated server mod's root with `replace_vanilla` (`replace_vanilla_commands`)
    /// takes vanilla's place wholesale: the client gets one `stop`, the mod's, and
    /// other vanilla roots stay.
    #[test]
    fn a_replaced_vanilla_root_replaces_vanillas_of_its_name() {
        let report: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "me":{"type":"literal","children":{"action":{"type":"argument","argument":{"type":"minecraft:message"},"executable":true}}},
                "stop":{"type":"literal","executable":true}}}"#,
        )
        .unwrap();
        let mods: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "stop":{"type":"literal","replace_vanilla":true,"children":{"now":{"type":"literal","executable":true}}}}}"#,
        )
        .unwrap();
        let tree = CommandTree::from_report(report);
        let builtin = Builtin::default();
        let packet = tree.packet_with(4, true, &builtin, &mods);
        let stops: Vec<_> = packet.nodes.iter().filter(|n| n.name == "stop").collect();
        assert_eq!(stops.len(), 1, "one root of the name");
        assert!(
            !stops[0].executable,
            "the mod's root, not vanilla's executable one"
        );
        assert!(packet.nodes.iter().any(|n| n.name == "now"));
        assert!(
            packet.nodes.iter().any(|n| n.name == "me"),
            "other roots stay"
        );
        let alone = tree.packet_with(4, true, &builtin, &Value::Null);
        let stop = alone.nodes.iter().find(|n| n.name == "stop").unwrap();
        assert!(stop.executable, "without a mod's root vanilla's is sent");
    }

    /// A vanilla alias of a root a mod took over goes with it: the client is sent the mod's
    /// `teleport` and no `tp`, which the server's dispatcher no longer has either.
    #[test]
    fn a_taken_roots_vanilla_alias_is_not_sent() {
        let report: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "teleport":{"type":"literal","executable":true},
                "tp":{"type":"literal","redirect":["teleport"]},
                "tell":{"type":"literal","redirect":["me"]},
                "me":{"type":"literal","executable":true}}}"#,
        )
        .unwrap();
        let mods: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "teleport":{"type":"literal","replace_vanilla":true,"children":{"far":{"type":"literal","executable":true}}}}}"#,
        )
        .unwrap();
        let tree = CommandTree::from_report(report);
        let packet = tree.packet_with(4, true, &Builtin::default(), &mods);
        let names: Vec<_> = packet.nodes.iter().map(|n| n.name.as_str()).collect();
        assert!(!names.contains(&"tp"), "{names:?}");
        assert!(
            names.contains(&"far") && names.contains(&"tell"),
            "{names:?}"
        );
    }

    #[test]
    fn levels_filter_and_redirects_resolve() {
        let report: Value = serde_json::from_str(
            r#"{"type":"root","children":{
                "say":{"type":"literal","children":{"message":{"type":"argument","argument":{"type":"minecraft:message"},"executable":true}},
                       "permissions":{"type":"minecraft:require","permission":{"type":"minecraft:command_level","level":"gamemasters"}}},
                "me":{"type":"literal","children":{"action":{"type":"argument","argument":{"type":"minecraft:message"},"executable":true}}},
                "stop":{"type":"literal","executable":true},
                "tell":{"type":"literal","redirect":["me"]}}}"#,
        )
        .unwrap();
        let tree = CommandTree::from_report(report);
        let builtin = Builtin::default();
        let guest = tree.packet(0, false, &builtin);
        let names: Vec<_> = guest.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["", "me", "tell", "action"]);
        // `tell` redirects to `me` (node 1).
        assert_eq!(guest.nodes[2].redirect, Some(1));
        let op = tree.packet(2, true, &builtin);
        let names: Vec<_> = op.nodes.iter().map(|n| n.name.as_str()).collect();
        // The root's children in vanilla's registration order.
        assert_eq!(
            names,
            ["", "me", "tell", "say", "stop", "action", "message"]
        );
        assert!(op.nodes[3].restricted);
    }

    #[test]
    fn native_execution_levels_filter_runnable_flags_not_public_children() {
        let mods = serde_json::json!({"type": "root", "children": {
            "foo": {"type": "literal", "executable": true, "execution_level": 4,
                "children": {"bar": {"type": "literal", "executable": true, "execution_level": 0}}}
        }});
        let tree = CommandTree::from_report(Value::Null);
        for level in 0..=4 {
            let packet = tree.packet_with(level, true, &Builtin::default(), &mods);
            let foo = packet.nodes.iter().find(|n| n.name == "foo").unwrap();
            assert_eq!(foo.executable, level == 4);
            assert!(!foo.restricted, "public child keeps the root traversable");
            assert!(
                packet
                    .nodes
                    .iter()
                    .find(|n| n.name == "bar")
                    .unwrap()
                    .executable
            );
            let dispatcher =
                crate::command::network::from_packet(&packet, &crate::command::Dispatcher::new());
            let registries = crate::command::Registries::default();
            assert_eq!(
                dispatcher.parse("foo", &registries).executable().is_ok(),
                level == 4
            );
            assert!(
                dispatcher
                    .parse("foo bar", &registries)
                    .executable()
                    .is_ok()
            );
        }
    }

    #[test]
    fn a_mods_custom_argument_is_a_word_that_asks_the_server() {
        let mut builtin = Builtin::default();
        builtin.registries.insert(
            "minecraft:command_argument_type".into(),
            horizon_protocol::registry::Ids::from_names(
                horizon_protocol::packets::play::ARGUMENT_TYPES
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            ),
        );
        let mods = serde_json::json!({"type": "root", "children": {
            "machine": {"type": "literal", "children": {
                "use": {"type": "literal", "children": {
                    "mode": {"type": "argument", "parser": "minecraft:word",
                        "properties": {}, "custom_argument": "test:machine",
                        "suggestions": "minecraft:ask_server", "executable": true}
                }}
            }}
        }});
        let tree = CommandTree::from_report(Value::Null);
        let packet = tree.packet_with(0, true, &builtin, &mods);
        let mode_node = packet.nodes.iter().find(|n| n.name == "mode").unwrap();
        assert_eq!(mode_node.suggestions, Some(NodeSuggestions::ask_server()));
        let (id, properties) = mode_node.parser.as_ref().unwrap();
        assert_eq!(
            horizon_protocol::packets::play::ARGUMENT_TYPES[*id as usize],
            "minecraft:word"
        );
        let expected = horizon_protocol::packets::play::ArgumentProperties::None;
        assert_eq!(
            horizon_protocol::packets::play::ArgumentProperties::decode(*id, properties),
            Ok(expected),
            "a vanilla client reads the custom argument as one word"
        );

        let dispatcher =
            crate::command::network::from_packet(&packet, &crate::command::Dispatcher::new());
        let registries = crate::command::Registries::default();
        assert!(
            dispatcher
                .parse("machine use press", &registries)
                .executable()
                .is_ok()
        );

        let id_mods = serde_json::json!({"type": "root", "children": {
            "modifier": {"type": "literal", "children": {
                "id": {"type": "argument", "parser": "minecraft:resource_location",
                    "custom_argument": "test:modifier",
                    "suggestions": "minecraft:ask_server", "executable": true}
            }}
        }});
        let id_packet = tree.packet_with(0, true, &builtin, &id_mods);
        let id_node = id_packet.nodes.iter().find(|n| n.name == "id").unwrap();
        assert_eq!(id_node.suggestions, Some(NodeSuggestions::ask_server()));
        let (parser_id, parser_properties) = id_node.parser.as_ref().unwrap();
        assert_eq!(
            horizon_protocol::packets::play::ARGUMENT_TYPES[*parser_id as usize],
            "minecraft:resource_location"
        );
        assert!(parser_properties.is_empty());
        let id_dispatcher =
            crate::command::network::from_packet(&id_packet, &crate::command::Dispatcher::new());
        assert!(
            id_dispatcher
                .parse("modifier tconstruct:haste", &registries)
                .executable()
                .is_ok()
        );
        let typed = "machine use pr";
        let (_, _, asks) = dispatcher.client_suggestions_asking(
            &dispatcher.parse(typed, &registries),
            typed.len(),
            &registries,
        );
        assert!(asks, "the client asks the server for the type's values");
    }

    #[test]
    fn native_argument_alternatives_survive_packet_reconstruction() {
        let mut builtin = Builtin::default();
        builtin.registries.insert(
            "minecraft:command_argument_type".into(),
            horizon_protocol::registry::Ids::from_names(
                horizon_protocol::packets::play::ARGUMENT_TYPES
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            ),
        );
        let mods = serde_json::json!({"type": "root", "children": {
            "foo": {"type": "literal", "children": {
                "a": {"type": "argument", "parser": "brigadier:integer", "executable": true, "execution_level": 4,
                    "children": {"bar": {"type": "literal", "executable": true, "execution_level": 0}}},
                "b": {"type": "argument", "parser": "brigadier:string", "properties": {"type": "word"}, "executable": true, "execution_level": 0}
            }},
            "denied": {"type": "literal", "children": {
                "a": {"type": "argument", "parser": "brigadier:integer", "executable": true, "execution_level": 4,
                    "children": {"bar": {"type": "literal", "executable": true, "execution_level": 0}}}
            }}
        }});
        let tree = CommandTree::from_report(Value::Null);
        for level in 0..=4 {
            let packet = tree.packet_with(level, true, &builtin, &mods);
            let dispatcher =
                crate::command::network::from_packet(&packet, &crate::command::Dispatcher::new());
            let registries = crate::command::Registries::default();
            let parsed = dispatcher.parse("foo 7", &registries);
            let (context, _) = parsed.executable().unwrap();
            assert_eq!(context.get("b").is_some(), level < 4);
            assert!(
                dispatcher
                    .parse("foo 7 bar", &registries)
                    .executable()
                    .is_ok()
            );
            assert_eq!(
                dispatcher
                    .parse("denied 7", &registries)
                    .executable()
                    .is_ok(),
                level == 4
            );
        }
    }

    #[test]
    fn server_mods_commands_follow_vanillas() {
        let report: Value = serde_json::from_str(
            r#"{"type":"root","children":{"me":{"type":"literal","children":{"action":{"type":"argument","argument":{"type":"minecraft:message"},"executable":true}}}}}"#,
        )
        .unwrap();
        let mods: Value = serde_json::from_str(
            r#"{"type":"root","children":{"beacon":{"type":"literal","executable":true,"children":{
                "height":{"type":"argument","parser":"brigadier:integer","properties":{"min":1,"max":64},"executable":true}}}}}"#,
        )
        .unwrap();
        let tree = CommandTree::from_report(report);
        let packet = tree.packet_with(0, true, &Builtin::default(), &mods);
        let names: Vec<_> = packet.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["", "me", "beacon", "action", "height"]);
        let beacon = &packet.nodes[2];
        assert!(beacon.executable && !beacon.restricted);
        assert_eq!(beacon.children, [4]);
        let height = packet.nodes[4].parser.as_ref().unwrap();
        assert_eq!(height.1, vec![3, 0, 0, 0, 1, 0, 0, 0, 64]);
        // No mods: vanilla's tree as it is.
        assert_eq!(
            tree.packet_with(0, true, &Builtin::default(), &Value::Null)
                .nodes
                .len(),
            3
        );
    }

    #[test]
    fn the_26_4_report_builds_a_decodable_command_packet() {
        use horizon_protocol::buf::{Codec, Reader, Writer};
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client/26.4.1");
        if !dir.is_dir() {
            return;
        }
        let tree = CommandTree::load(&dir).expect("commands.json");
        let path = Builtin::find(&dir).expect("registries.json");
        let builtin = Builtin::load(&path).expect("registries.json");
        let packet = tree.packet(4, false, &builtin);
        let mut w = Writer::new();
        Commands::write(&packet, &mut w);
        let decoded = Commands::read(&mut Reader::new(&w.data)).expect("decodable tree");
        assert_eq!(decoded.nodes.len(), packet.nodes.len());
        assert!(decoded.nodes.iter().any(|n| {
            n.name == "time"
                && n.parser.as_ref().is_some_and(|(id, _)| {
                    horizon_protocol::packets::play::ARGUMENT_TYPES[*id as usize]
                        == "minecraft:time"
                })
        }));
    }
}

/// Horizon selector metadata sent beside Commands.
pub mod selector_sync;
