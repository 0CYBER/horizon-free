//! Mod command paths that ask a permission node (design note "Command paths").
//!
//! Once the server's permission handler is selected, the built-in one or a mod's, a usage's node
//! decides for a player: the usage's operator level is set aside, the node's answer decides who
//! sees the path in their command tree and who may run it, and an error refuses the run instead
//! of falling back to a level. The built-in handler answers from the node's default: `Level`
//! against the player's operator level, `Nobody` for no one. When the permission setup failed or
//! `permission-handler` names no handler a mod provided, a usage with a node is left out of the
//! tree: it never runs at a level. So is it while the server has not gathered its nodes.
//! A source with no player behind it (the console, a command block, a minecart, a function no
//! player runs) has no UUID to ask about: it runs a gated path when its permission level meets
//! the usage's level, as it did before nodes, whatever the handler would answer. A function or an
//! advancement reward a player runs asks that player's node. Vanilla's commands and mod commands
//! without a node never reach this module's decisions.

use super::{CommandArguments, runs_at, usage_nodes};
use crate::game::node_answers::allows;
use crate::game::permission_service::NodePolicy;
use mod_api::{
    Command, CommandSource, NodeCommand, PermissionError, PermissionNode, PermissionValueType,
};
use std::collections::HashSet;

/// Something that answers a node for a player's UUID: the game's service in production.
pub(super) trait NodeAnswers {
    /// The node's answer for a player's `uuid`, online or offline.
    fn answer(&mut self, node: &PermissionNode, uuid: u128) -> Result<bool, PermissionError>;
}

/// The game as the answerer of nodes for a run: each answer goes through its selected handler.
pub(super) struct GameNodes<'a, 'g>(pub(super) &'a mut crate::game::Game<'g>);

impl NodeAnswers for GameNodes<'_, '_> {
    fn answer(&mut self, node: &PermissionNode, uuid: u128) -> Result<bool, PermissionError> {
        self.0.permission_query_bool(node, uuid)
    }
}

/// The game as the answerer of nodes for a tree: an answer the game keeps for the player
/// (`kept_node_answer`) is not asked again until a resend drops it.
pub(super) struct KeptGameNodes<'a, 'g>(pub(super) &'a mut crate::game::Game<'g>);

impl NodeAnswers for KeptGameNodes<'_, '_> {
    fn answer(&mut self, node: &PermissionNode, uuid: u128) -> Result<bool, PermissionError> {
        Ok(self.0.kept_node_answer(node, uuid))
    }
}

/// The runnable paths a usage names, each as the names of the dispatcher nodes the command tree
/// builds for it (`pay <player:player> <amount:integer>` is `pay`, `player`, `amount`). The names
/// come from the parser that builds the tree (`usage_nodes`), not from the usage's text, so a
/// name that keeps a leading delimiter (`<<x:word>` names `<x`) is the name the dispatcher has.
/// A path ends where the next word is optional or the usage ends, so `balance [player:player]`
/// runs at `balance` and at `balance player`. `None` when the tree would refuse the usage.
pub(super) fn runnable_paths(usage: &str, custom: &CommandArguments) -> Option<Vec<Vec<String>>> {
    let nodes = usage_nodes(usage, custom).ok()?;
    let mut names = Vec::new();
    let mut paths = Vec::new();
    for (index, (name, _, _)) in nodes.iter().enumerate() {
        names.push(name.clone());
        if runs_at(&nodes, index) {
            paths.push(names.clone());
        }
    }
    Some(paths)
}

/// One runnable path a node decides.
#[derive(Clone)]
struct GatedPath {
    /// The dispatcher names from the root.
    path: Vec<String>,
    /// The node that answers it for a player.
    node: PermissionNode,
    /// The usages that name the path: each one's index (in the usages [`split_usages`] returns)
    /// and level. A source without a player must meet the lowest level of those the tree kept.
    usages: Vec<(usize, u8)>,
}

/// The usages a tree is built from, and the paths a node decides.
#[derive(Clone, Default)]
pub(super) struct NodeGate {
    paths: Vec<GatedPath>,
}

impl NodeGate {
    /// Whether no path asks a node.
    pub(super) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The node that decides the path (dispatcher names, as [`path_names`] gives them), and the
    /// level a source without a player must have to run it.
    pub(super) fn node(&self, path: &[String]) -> Option<(&PermissionNode, u8)> {
        let gated = self
            .paths
            .iter()
            .find(|gated| gated.path.as_slice() == path)?;
        let level = gated.usages.iter().map(|&(_, level)| level).min()?;
        Some((&gated.node, level))
    }

    /// The nodes of the gated paths under the root named `root`, each node once.
    pub(super) fn nodes_under(&self, root: &str) -> Vec<PermissionNode> {
        let mut nodes: Vec<PermissionNode> = Vec::new();
        for gated in &self.paths {
            let under = gated.path.first().is_some_and(|first| first == root);
            if under && !nodes.iter().any(|node| node.name == gated.node.name) {
                nodes.push(gated.node.clone());
            }
        }
        nodes
    }

    /// Drops the paths of usages the tree left out (`command_tree_accepting`'s rejected
    /// indexes), so a refused usage's path stays ungated and unhidden. A path another accepted
    /// usage also names stays.
    pub(super) fn without_usages(&mut self, rejected: &[usize]) {
        for gated in &mut self.paths {
            gated.usages.retain(|(usage, _)| !rejected.contains(usage));
        }
        self.paths.retain(|gated| !gated.usages.is_empty());
    }

    /// The gated paths the node refuses `uuid` for, which the player's tree leaves out. An
    /// error refuses the path too, and is logged. Each node is asked once for the player, however
    /// many paths it gates: a tree send makes one handler call per node, not per path.
    pub(super) fn denied_for<A: NodeAnswers>(
        &self,
        answers: &mut A,
        uuid: u128,
    ) -> Vec<Vec<String>> {
        let mut asked: Vec<(&str, bool)> = Vec::new();
        let mut denied = Vec::new();
        for gated in &self.paths {
            let node = &gated.node;
            let allowed = match asked.iter().find(|(name, _)| *name == node.name) {
                Some((_, allowed)) => *allowed,
                None => {
                    let allowed = allows(node, answers.answer(node, uuid));
                    asked.push((&node.name, allowed));
                    allowed
                }
            };
            if !allowed {
                denied.push(gated.path.clone());
            }
        }
        denied
    }
}

/// Whether a run of a gated path is refused for `origin`. A player's node is asked; an error
/// refuses, and is logged. Any other origin (console, command block, minecart, function) has no
/// UUID: it runs when its permission level meets the usages' `level`.
pub(super) fn refuses<A: NodeAnswers>(
    answers: &mut A,
    node: &PermissionNode,
    level: u8,
    origin: &CommandSource,
) -> bool {
    let CommandSource::Player { player, .. } = origin else {
        return origin.permission().level() < level;
    };
    !allows(node, answers.answer(node, player.uuid()))
}

/// The dispatcher's names along a parsed command (`Context::nodes`), without the root.
pub(super) fn path_names<R>(
    dispatcher: &horizon_client::command::Dispatcher,
    parsed: &[(usize, R)],
) -> Vec<String> {
    parsed
        .iter()
        .filter_map(|(id, _)| dispatcher.nodes.get(*id))
        .filter(|node| !matches!(node.kind, horizon_client::command::NodeKind::Root))
        .map(|node| node.name().to_owned())
        .collect()
}

/// Splits the mods' usages (`plain` from `register_commands`, `with_nodes` from
/// `register_node_commands`) into the ones the tree is built from and the gate. The tree's
/// usages are the plain ones, then the gated ones that stay. With a handler selected (the
/// built-in one or a mod's), a gated usage goes on at level 0 and its runnable paths are gated.
/// When the policy is `Refused` (no handler is selected: the nodes are not gathered, the
/// permission setup failed, or `permission-handler` names no gathered handler) every gated usage
/// is left out and named in the problems: it never runs at an operator level.
/// Usages are also left out for a node that is not Boolean, a path shared with an ungated
/// usage, or a path another node gates.
pub(super) fn split_usages(
    plain: &[Command],
    with_nodes: &[NodeCommand],
    policy: NodePolicy,
    custom: &CommandArguments,
) -> (Vec<Command>, NodeGate, Vec<String>) {
    let mut out = Vec::with_capacity(plain.len() + with_nodes.len());
    let mut gate = NodeGate::default();
    let mut problems = Vec::new();
    let ungated: HashSet<Vec<String>> = plain
        .iter()
        .filter_map(|command| runnable_paths(&command.usage, custom))
        .flatten()
        .collect();
    out.extend(plain.iter().cloned());
    for entry in with_nodes {
        let (command, node) = (&entry.command, &entry.node);
        if !matches!(node.value_type, PermissionValueType::Boolean) {
            problems.push(format!(
                "`{}`: permission node `{}` is not a Boolean node",
                command.usage, node.name
            ));
            continue;
        }
        match policy {
            NodePolicy::Refused => {
                problems.push(format!(
                    "`{}`: no permission handler answers (the nodes are not gathered, the setup failed or the handler is missing), so the usage with node `{}` is refused",
                    command.usage, node.name
                ));
                continue;
            }
            NodePolicy::Handler => {}
        }
        // A usage the tree's parser refuses is left out: it has no dispatcher node to gate.
        let Some(paths) = runnable_paths(&command.usage, custom) else {
            problems.push(format!(
                "`{}`: the command tree cannot read this usage, so it is left out",
                command.usage
            ));
            continue;
        };
        if let Some(path) = paths.iter().find(|path| ungated.contains(*path)) {
            problems.push(format!(
                "`{}`: its path `{}` is also an ungated usage's, so it is left out",
                command.usage,
                path.join(" ")
            ));
            continue;
        }
        if let Some(path) = paths.iter().find(|path| {
            gate.paths
                .iter()
                .any(|gated| gated.path == **path && gated.node.name != node.name)
        }) {
            problems.push(format!(
                "`{}`: its path `{}` is gated by another permission node, so it is left out",
                command.usage,
                path.join(" ")
            ));
            continue;
        }
        let index = out.len();
        for path in paths {
            match gate.paths.iter_mut().find(|gated| gated.path == path) {
                Some(gated) => gated.usages.push((index, command.level)),
                None => gate.paths.push(GatedPath {
                    path,
                    node: node.clone(),
                    usages: vec![(index, command.level)],
                }),
            }
        }
        // The tree offers it to every level: the node decides who sees and runs it. Its
        // `denied_message` text stays with it.
        let mut open = command.clone();
        open.level = 0;
        out.push(open);
    }
    (out, gate, problems)
}
