//! The mods' commands as the session holds them (`register_commands`). As on the reference
//! loader, the mods are asked whenever the session's command tree is built: when a world opens,
//! before its functions load, and on each `/reload`. The tree lives on `Game`, so a function
//! line naming a mod command parses with no hub; a hub, once there is one, takes that same tree.

use super::permission_gate::{self, NodeGate};
use super::{
    CommandArguments, Game, command_arguments, command_tree, command_tree_accepting,
    register_dispatcher,
};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

/// The commands the mods registered, as the session's tree holds them.
pub(in crate::game) struct NativeCommands {
    /// Each root's traversal level.
    pub(super) levels: HashMap<String, u8>,
    /// Each root's text for a player below its level (`Command::denied_message`).
    pub(super) denied: HashMap<String, String>,
    /// The mods' tree, without Horizon's moderation commands.
    pub(super) tree: Value,
    pub(super) arguments: CommandArguments,
    /// The usages the mods registered, for the hub's tree with the moderation commands.
    usages: Vec<mod_api::Command>,
    /// The command paths a permission node decides for each player (empty without a custom
    /// permission handler).
    pub(super) gate: NodeGate,
    /// The vanilla roots a dedicated server's mods took over (`replace_vanilla_commands`), each
    /// with the mod that has it.
    pub(super) taken: HashMap<String, &'static str>,
    /// Why a root two mods claim stayed vanilla's: a dedicated server refuses to start on one.
    pub(super) conflicts: Vec<String>,
}

/// The session's state of the mods' commands.
#[derive(Default)]
pub(in crate::game) struct NativeCommandState {
    /// A mod asked for its commands again (`refresh_commands`): done at the next server tick.
    pub(in crate::game) refresh: bool,
    pub(in crate::game) registered: Option<NativeCommands>,
    /// Bumped each time the mods are asked; a hub holds the one it was given.
    generation: u64,
    /// The command sources mods kept to answer later (`Commands::detach_reply`).
    pub(super) replies: super::command_reply::ReplyBook,
    /// The connections of held arrivals whose first tree a deferred placement left out: sent at
    /// confirmation whatever the gate is then (`send_held_initial_tree`).
    pub(in crate::game) held_trees: Vec<u32>,
    /// Whether the mods are being asked what each player's tree keeps (`native_filter_commands`).
    /// `player_commands_sent` gets a mutable host, so it can resend a tree, which would ask again:
    /// a resend made meanwhile waits for the pass (`deferred_resends`).
    pub(in crate::game) filtering: bool,
    /// The players whose tree a mod asked to resend while a permission query was answered or a
    /// pass ran: resent once neither does (`run_deferred_tree_resends`).
    pub(in crate::game) deferred_resends: Vec<mod_api::PlayerRef>,
    /// The node sight was asked to refresh while a permission query was answered.
    pub(in crate::game) deferred_sight: bool,
    /// Whether the deferred resends are being sent.
    pub(in crate::game) resending: bool,
    /// How many node decisions are being published (`publishing`): what a handler asks for
    /// meanwhile waits until the outermost has committed its answers, paths and sight.
    pub(in crate::game) publishing: u32,
    /// `command-override.<root>=<mod id>` from `server.properties`: who gets a root two mods claim.
    pub(in crate::game) overrides: HashMap<String, String>,
}

impl NativeCommandState {
    /// The root a mod's command `line` (without its slash) is looked up by: its first word, as
    /// typed.
    pub(in crate::game) fn root(line: &str) -> &str {
        line.split(' ').next().unwrap_or_default()
    }

    /// Whether a mod registered `root`, one of Horizon's own moderation commands (`/mute`,
    /// `/tempban`...): the built-in one yields to it, in the tree and when it runs.
    pub(in crate::game) fn builtin_yields(&self, root: &str) -> bool {
        self.registered
            .as_ref()
            .is_some_and(|registered| registered.levels.contains_key(root))
    }

    /// The traversal level of a mod's root (`line`, without its slash), when registered.
    /// The parsed executable node enforces its own usage level separately.
    pub(in crate::game) fn level(&self, line: &str) -> Option<u8> {
        self.registered
            .as_ref()?
            .levels
            .get(Self::root(line))
            .copied()
    }

    /// The text a player below the level of `line`'s root is answered with, when a usage of that
    /// root set one (`Command::denied_message`); `None` keeps vanilla's unknown-command answer.
    pub(in crate::game) fn denied(&self, line: &str) -> Option<&str> {
        self.registered
            .as_ref()?
            .denied
            .get(Self::root(line))
            .map(String::as_str)
    }

    /// The mod that took over the vanilla root `name` on this dedicated server, if one did.
    pub(in crate::game) fn taken(&self, name: &str) -> Option<&'static str> {
        self.registered.as_ref()?.taken.get(name).copied()
    }

    /// Why a vanilla root two mods claim has no owner, one line per root.
    pub(in crate::game) fn conflicts(&self) -> &[String] {
        self.registered
            .as_ref()
            .map_or(&[], |commands| commands.conflicts.as_slice())
    }

    /// The denied text for a player of `permission` typing `line`: only when the player is below
    /// the root's traversal level, which is its lowest usage level. A player who reaches the root
    /// is refused further in by the dispatcher, with vanilla's answer.
    pub(in crate::game) fn denied_for(&self, line: &str, permission: u8) -> Option<&str> {
        if permission >= self.level(line)? {
            return None;
        }
        self.denied(line)
    }
}

impl Game<'_> {
    /// `Commands`' constructor with `RegisterCommandsEvent`: asks the mods for their commands and
    /// builds the session's tree, vanilla's for `features` with the mods' on top. Called before
    /// functions are admitted (world open and each reload), so both function checks see them.
    pub(in crate::game) fn build_native_commands(&mut self, features: &[String]) {
        // A server hook: a client's tree is the one its server sends.
        if !self.is_logical_server() {
            return;
        }
        // Inside a permission answer (a handler that reloads) the handler's service is out of the
        // game and reads as not gathered: a rebuild would leave every gated usage out. It is
        // asked again for the next tick instead.
        if self.permission_query_state.is_active() {
            log::warn!(
                "Horizon: the mods' commands are not rebuilt inside a permission answer; they are rebuilt at the next tick"
            );
            self.native_commands.refresh = true;
            return;
        }
        let mut registered = Vec::new();
        self.native_register_commands(&mut registered);
        let owners = mod_api::__private::take_usage_owners();
        // Only a dedicated server's mods take vanilla roots over; LAN and single player keep them.
        let mut claims = Vec::new();
        if self.options.dedicated.is_some() {
            self.native_replace_vanilla_commands(&mut claims);
        }
        let mut with_nodes = Vec::new();
        self.native_register_node_commands(&mut with_nodes);
        let node_owners = mod_api::__private::take_usage_owners();
        let policy = self.permission_service.node_policy();
        let arguments = command_arguments();
        let vanilla = horizon_client::command::vanilla::session_dispatcher(
            &self.level.rule_registry,
            features,
        );
        let hub = self.lan.as_ref().map(|host| &host.hub);
        let is_vanilla = |name: &str| {
            hub.is_some_and(|hub| hub.vanilla_command(name)) || vanilla.find(name).is_some()
        };
        let (mut taken, conflicts, lost) =
            resolve_claims(&claims, &self.native_commands.overrides, is_vanilla);
        for conflict in conflicts.iter().chain(&lost) {
            log::error!("Horizon: {conflict}");
        }
        // A taken root keeps only its winner's usages, plain or gated, before the gate splits
        // them by node.
        let registered = owned_usages(registered, &owners, &taken, |c| &c.usage);
        let with_nodes = owned_usages(with_nodes, &node_owners, &taken, |c| &c.command.usage);
        let (usages, mut gate, gate_problems) =
            permission_gate::split_usages(&registered, &with_nodes, policy, &arguments);
        for p in gate_problems {
            log::warn!("Horizon: a native mod's command was left out: {p}");
        }
        let (tree, levels, problems, rejected) = command_tree_accepting(
            &usages,
            |name| !taken.contains_key(name) && is_vanilla(name),
            &arguments,
        );
        for p in problems {
            log::warn!("Horizon: a native mod's command was left out: {p}");
        }
        // A usage the tree refused (a vanilla name, another kind, a usage that does not parse)
        // must not leave its paths gated or hidden.
        gate.without_usages(&rejected);
        // A root whose owner has no usage left in the tree (none registered, or all refused)
        // stays vanilla's: taking it would leave no command of that name, the console's included.
        // The other mods' usages of it were vanilla names, so the tree is the same.
        taken.retain(|root, owner| {
            let kept = levels.contains_key(root);
            if !kept {
                log::error!(
                    "Horizon: the mod {owner} takes over /{root} but none of its usages of /{root} was accepted; vanilla's /{root} stays"
                );
            }
            kept
        });
        if self.server_lists.is_some() {
            for root in super::super::mutes::MUTE_COMMANDS
                .iter()
                .chain(&super::super::tempban::TEMPBAN_COMMANDS)
                .filter(|root| levels.contains_key(**root))
            {
                log::info!("Horizon: /{root} is a mod's; Horizon's built-in /{root} yields to it");
            }
        }
        let state = &mut self.native_commands;
        state.generation = state.generation.wrapping_add(1);
        state.registered = Some(NativeCommands {
            levels,
            denied: denied_texts(&usages),
            tree,
            arguments,
            usages,
            gate,
            taken,
            conflicts,
        });
        self.ui.dispatcher.0 = Arc::new(vanilla);
        self.restore_native_commands();
    }

    /// Gives the hub the session's mod commands, with Horizon's moderation commands, when it
    /// lacks them; first asks the mods again when one asked (`native_refresh_commands`), and then
    /// sends every player their tree.
    pub(in crate::game) fn register_native_commands(&mut self) {
        // A reload asked inside a permission answer is done now, whole (`cmd_reload`).
        self.run_deferred_reload();
        // What a deferred batch left pending (a sight change asked while it ran) is done now.
        self.run_deferred_tree_resends();
        let refresh = std::mem::take(&mut self.native_commands.refresh);
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if refresh || self.native_commands.registered.is_none() {
            self.build_native_commands(&self.level.enabled_features.clone());
        } else if host.native_commands_sent == Some(self.native_commands.generation) {
            return;
        }
        let (Some(commands), Some(host)) = (&self.native_commands.registered, self.lan.as_mut())
        else {
            return;
        };
        // Horizon's own moderation commands go in the same tree, so operators' clients complete
        // them instead of showing them as unknown; the game still runs them itself
        // (`run_guest_command`). A root a mod registered is the mod's (`builtin_yields`).
        let extras: Vec<mod_api::Command> =
            super::super::tempban::moderation_commands(self.server_lists.is_some())
                .into_iter()
                .filter(|usage| {
                    let root = usage.usage.split(' ').next().unwrap_or_default();
                    !commands.levels.contains_key(root)
                })
                .collect();
        let usages = [commands.usages.as_slice(), &extras].concat();
        let (tree, _, _) = command_tree(
            &usages,
            |name| !commands.taken.contains_key(name) && host.hub.vanilla_command(name),
            &commands.arguments,
        );
        let replacing = host.native_commands_sent.is_some();
        host.native_commands_sent = Some(self.native_commands.generation);
        host.hub
            .set_selector_tokens(super::super::native_entity_selectors::selector_tokens());
        if refresh || replacing {
            host.hub.store_mod_commands(0, tree);
            self.resend_commands_filtered();
        } else {
            host.hub.set_mod_commands(0, tree);
        }
    }

    /// Restore mod nodes after vanilla rebuilds the session's command tree.
    pub(in crate::game) fn restore_native_commands(&mut self) {
        if let Some(commands) = &self.native_commands.registered {
            let dispatcher = Arc::make_mut(&mut self.ui.dispatcher.0);
            remove_roots(dispatcher, &commands.taken);
            register_dispatcher(
                dispatcher,
                &commands.tree,
                "native_mod_command",
                &commands.arguments,
            );
        }
    }
}

/// The `command-override.<root>=<mod id>` lines of `server.properties`.
pub(in crate::game) fn command_overrides(
    properties: &horizon_java_properties::Properties,
) -> HashMap<String, String> {
    properties
        .map
        .iter()
        .filter_map(|(key, value)| {
            let root = command_root(key.strip_prefix("command-override.")?);
            Some((root.to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// The root a claim or an override line names: its first word, whatever spaces surround it,
/// without a leading slash.
fn command_root(text: &str) -> &str {
    let word = text.split_whitespace().next().unwrap_or_default();
    word.strip_prefix('/').unwrap_or(word)
}

/// Who gets each vanilla root the mods claim: the one mod that claims it, or the mod its
/// `command-override` line names. A root two mods claim with no line naming one of them stays
/// vanilla's, and its conflict line says why (the server refuses to start). A lone claim whose line
/// names another mod loses and the root stays vanilla's, with the third list's line saying why.
/// Roots vanilla doesn't have are not claims.
fn resolve_claims(
    claims: &[mod_api::Answered<String>],
    overrides: &HashMap<String, String>,
    vanilla: impl Fn(&str) -> bool,
) -> (HashMap<String, &'static str>, Vec<String>, Vec<String>) {
    let mut claimers: std::collections::BTreeMap<&str, Vec<&'static str>> = Default::default();
    for claim in claims {
        let root = command_root(&claim.answer);
        if !vanilla(root) {
            continue;
        }
        let mods = claimers.entry(root).or_default();
        if !mods.contains(&claim.mod_id) {
            mods.push(claim.mod_id);
        }
    }
    let mut taken = HashMap::new();
    let mut conflicts = Vec::new();
    let mut lost = Vec::new();
    for (root, mods) in claimers {
        let chosen = match (mods.as_slice(), overrides.get(root)) {
            ([only], Some(name)) if name != only => {
                lost.push(format!(
                    "command-override.{root}={name} names a mod that doesn't take over /{root}, so {only}'s claim loses and vanilla's /{root} stays"
                ));
                continue;
            }
            ([only], _) => Some(*only),
            (_, Some(name)) => mods.iter().copied().find(|id| id == name),
            _ => None,
        };
        match chosen {
            Some(owner) => {
                taken.insert(root.to_owned(), owner);
            }
            None => conflicts.push(format!(
                "the mods {} all take over /{root}: set command-override.{root}=<mod id> in server.properties to choose one{}",
                mods.join(" and "),
                overrides
                    .get(root)
                    .map(|name| format!(" (it names {name}, which doesn't)"))
                    .unwrap_or_default()
            )),
        }
    }
    (taken, conflicts, lost)
}

/// The usages left once each taken root keeps only its owner's: `owners` names the mod of each
/// usage by index (a usage it doesn't name is kept), and `usage` reads an entry's usage text.
fn owned_usages<T>(
    usages: Vec<T>,
    owners: &[&'static str],
    taken: &HashMap<String, &'static str>,
    usage: impl Fn(&T) -> &str,
) -> Vec<T> {
    usages
        .into_iter()
        .enumerate()
        .filter(|(index, entry)| {
            // The parser's literal: a usage's `/list` is a root of its own, not vanilla's `list`.
            let root = usage(entry).split_whitespace().next().unwrap_or_default();
            match (taken.get(root), owners.get(*index)) {
                (Some(owner), Some(by)) => owner == by,
                _ => true,
            }
        })
        .map(|(_, usage)| usage)
        .collect()
}

/// Takes vanilla's root literals named in `taken` out of `dispatcher`, with the root aliases that
/// redirect to them, so the mods' commands of those names are the only ones.
fn remove_roots(
    dispatcher: &mut horizon_client::command::Dispatcher,
    taken: &HashMap<String, &'static str>,
) {
    if taken.is_empty() {
        return;
    }
    let removed: Vec<usize> = dispatcher.nodes[0]
        .children
        .iter()
        .copied()
        .filter(|&child| taken.contains_key(dispatcher.nodes[child].name()))
        .collect();
    let nodes = &dispatcher.nodes;
    let kept: Vec<usize> = nodes[0]
        .children
        .iter()
        .copied()
        .filter(|child| {
            !removed.contains(child)
                && nodes[*child]
                    .redirect
                    .is_none_or(|target| !removed.contains(&target))
        })
        .collect();
    dispatcher.nodes[0].children = kept;
}
/// The root of each usage that sets a denied text: the first usage of a root that sets one
/// answers for it, so a usage's own level still decides who runs the command.
fn denied_texts(usages: &[mod_api::Command]) -> HashMap<String, String> {
    let mut texts = HashMap::new();
    for usage in usages {
        let Some(text) = &usage.denied else {
            continue;
        };
        let root = usage.usage.split(' ').next().unwrap_or_default();
        texts.entry(root.to_owned()).or_insert_with(|| text.clone());
    }
    texts
}

impl Game<'_> {
    /// `Commands::command_info`: the command `label` names, a leading slash dropped. A native
    /// mod's registered usage first, else vanilla's root command in the session's tree (the mods'
    /// nodes are there too, but a mod's usage was already tried).
    pub(in crate::game) fn native_command_info(&self, label: &str) -> Option<mod_api::CommandInfo> {
        let label = label.strip_prefix('/').unwrap_or(label);
        let empty = HashMap::new();
        let (usages, levels) = match &self.native_commands.registered {
            Some(commands) => (commands.usages.as_slice(), &commands.levels),
            None => (&[][..], &empty),
        };
        mod_command_info(usages, levels, label)
            .or_else(|| vanilla_command_info(&self.ui.dispatcher.0, label))
    }

    /// `Commands::command_names`: the root names of the mods' usages and of vanilla's roots
    /// (aliases included), sorted, each once.
    pub(in crate::game) fn native_command_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        if let Some(commands) = &self.native_commands.registered {
            // Only the roots the tree registered; a usage `command_tree` left out is not one.
            names.extend(commands.levels.keys().cloned());
        }
        let dispatcher = &self.ui.dispatcher.0;
        names.extend(
            dispatcher.nodes[0]
                .children
                .iter()
                .map(|&child| dispatcher.nodes[child].name().to_owned()),
        );
        names.into_iter().collect()
    }
}

/// The native mods' command whose root is `label`: its usages in registration order, and its
/// level from `levels` (the registered roots, as `command_tree` returned them). None when
/// `label` is not a registered root, so a usage the tree left out never answers.
fn mod_command_info(
    usages: &[mod_api::Command],
    levels: &HashMap<String, u8>,
    label: &str,
) -> Option<mod_api::CommandInfo> {
    let level = *levels.get(label)?;
    let mine: Vec<&mod_api::Command> = usages
        .iter()
        .filter(|command| command.usage.split_whitespace().next() == Some(label))
        .collect();
    Some(mod_api::CommandInfo::new(
        label.to_owned(),
        Vec::new(),
        mine.iter().map(|command| command.usage.clone()).collect(),
        level,
        false,
    ))
}

/// Vanilla's root command `label` names in `d`, an alias (a root literal that only redirects to
/// another root command, `tp`) resolved to its target. Its aliases are the roots redirecting to it.
fn vanilla_command_info(
    d: &horizon_client::command::Dispatcher,
    label: &str,
) -> Option<mod_api::CommandInfo> {
    let roots = &d.nodes[0].children;
    let mut node = d.find(label)?;
    if let Some(target) = d.nodes[node]
        .redirect
        .filter(|target| roots.contains(target))
    {
        node = target;
    }
    let aliases = roots
        .iter()
        .filter(|&&root| root != node && d.nodes[root].redirect == Some(node))
        .map(|&root| d.nodes[root].name().to_owned())
        .collect();
    let usages = d
        .smart_usage(0, 4)
        .into_iter()
        .filter(|(root, _)| *root == node)
        .map(|(_, usage)| usage)
        .collect();
    Some(mod_api::CommandInfo::new(
        d.nodes[node].name().to_owned(),
        aliases,
        usages,
        d.nodes[node].permission,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_shows_only_when_the_whole_root_is_above_the_player() {
        let state = NativeCommandState {
            registered: Some(NativeCommands {
                levels: HashMap::from([("music".to_owned(), 0), ("mod".to_owned(), 2)]),
                denied: HashMap::from([
                    ("music".to_owned(), "No.".to_owned()),
                    ("mod".to_owned(), "Staff only.".to_owned()),
                ]),
                tree: Value::Null,
                arguments: CommandArguments::default(),
                usages: Vec::new(),
                gate: NodeGate::default(),
                taken: HashMap::new(),
                conflicts: Vec::new(),
            }),
            ..NativeCommandState::default()
        };
        // A root with a public and a protected usage has level 0: a level-0 guest typing
        // `music stop` is refused by the dispatcher, not by the text.
        assert_eq!(state.denied_for("music stop", 0), None);
        assert_eq!(state.denied_for("mod ban", 1), Some("Staff only."));
        assert_eq!(state.denied_for("mod ban", 2), None);
        assert_eq!(state.denied_for("unknown", 0), None);
    }

    #[test]
    fn the_first_denied_text_of_a_root_answers_for_it() {
        let usages = [
            mod_api::Command::op("music <name:word>", 2),
            mod_api::Command::op("music stop", 2).denied_message("Ask a moderator."),
            mod_api::Command::new("music").denied_message("Not for you."),
            mod_api::Command::new("other"),
        ];
        let texts = denied_texts(&usages);
        assert_eq!(texts.len(), 1);
        assert_eq!(
            texts.get("music").map(String::as_str),
            Some("Ask a moderator.")
        );
        assert_eq!(usages[0].denied, None);
    }

    #[test]
    fn a_mod_command_answers_with_its_usages_and_the_lowest_level() {
        let usages = [
            mod_api::Command::new("warp <name:word>"),
            mod_api::Command::op("warp set <name:word>", 2),
            mod_api::Command::op("warpadmin", 3),
        ];
        let levels = HashMap::from([("warp".to_owned(), 0), ("warpadmin".to_owned(), 3)]);
        let info = mod_command_info(&usages, &levels, "warp").unwrap();
        assert_eq!(info.name, "warp");
        assert_eq!(info.usages, ["warp <name:word>", "warp set <name:word>"]);
        assert_eq!(info.level, 0);
        assert!(info.aliases.is_empty());
        assert!(!info.vanilla);
        assert_eq!(
            mod_command_info(&usages, &levels, "warpadmin")
                .unwrap()
                .level,
            3
        );
        assert_eq!(mod_command_info(&usages, &levels, "missing"), None);
    }

    #[test]
    fn a_usage_the_tree_left_out_is_not_answered() {
        let usages = [
            mod_api::Command::new("foo <x:bogus>"),
            mod_api::Command::new("give <x:word>"),
        ];
        let arguments = command_arguments();
        let (_, levels, problems) = command_tree(&usages, |name| name == "give", &arguments);
        assert_eq!(problems.len(), 2);
        assert_eq!(mod_command_info(&usages, &levels, "foo"), None);
        assert_eq!(mod_command_info(&usages, &levels, "give"), None);
    }

    #[test]
    fn a_vanilla_alias_resolves_to_its_target_with_the_alias_named() {
        let mut d = horizon_client::command::Dispatcher::new();
        let teleport = d.literal(0, "teleport");
        d.requires(teleport, 2);
        let alias = d.literal(0, "tp");
        d.redirect(alias, teleport);
        let info = vanilla_command_info(&d, "tp").unwrap();
        assert_eq!(info.name, "teleport");
        assert_eq!(info.aliases, ["tp"]);
        assert_eq!(info.level, 2);
        assert!(info.vanilla);
        assert_eq!(
            vanilla_command_info(&d, "teleport").unwrap().aliases,
            ["tp"]
        );
        assert_eq!(vanilla_command_info(&d, "missing"), None);
    }
}
