//! `/antidupe` command registration, stack-id clearing, and query dispatch.

use super::host::{CommandHost, R};
use horizon_client::{
    command::{Arg, Context, Dispatcher, NodeKind, args::ArgType},
    items::ItemStack,
    lan::provenance::ProvenanceRequester,
    text::Text,
};
use horizon_core::provenance::{Query, StackId};

/// What `/antidupe` needs from the game.
pub trait ProvenanceHost: CommandHost {
    /// Required permission level for `/antidupe`, or `None` when provenance is unavailable.
    fn required_permission(&self) -> Option<u8>;
    /// Current command source permission level.
    fn source_permission(&self) -> u8;
    /// Whether the command source has suppressed output (`silent`).
    fn source_silent(&self) -> bool;
    /// Resolves the authorized requester (operator guest or server console), or `None` if refused.
    fn requester(&self) -> Option<ProvenanceRequester>;
    /// Whether quarantine/release commands are enabled on the hub.
    fn quarantine_enabled(&self) -> bool;
    /// Executes `query` for `requester`, returning output lines if available.
    fn run_query(&mut self, requester: ProvenanceRequester, query: &Query) -> Option<Vec<String>>;
    /// Sends a system message line to the command source.
    fn system_message(&mut self, message: Text);
}

/// Registers the `/antidupe` command tree on `tree`.
pub fn register(tree: &mut Dispatcher, level: u8, quarantine: bool) {
    // The dedicated hub attaches after resource loading builds the parser.
    // Give this root the same definition at startup and on command reload.
    if let Some(root) = tree.find("antidupe") {
        let has = |command| {
            tree.nodes[root]
                .children
                .iter()
                .any(|&child| tree.nodes[child].command == Some(command))
        };
        if has("antidupe.status")
            && tree.nodes[root].children.iter().any(|&child| {
                matches!(&tree.nodes[child].kind, NodeKind::Literal(name) if name == "quarantine")
            }) == quarantine
        {
            return;
        }
        tree.nodes[0].children.retain(|&child| child != root);
    }
    let root = tree.literal(0, "antidupe");
    tree.requires(root, level.max(1));
    let status = tree.literal(root, "status");
    tree.executes(status, "antidupe.status");
    for (name, handler) in [
        ("trace", "antidupe.trace"),
        ("quarantine", "antidupe.quarantine"),
        ("release", "antidupe.release"),
    ] {
        if name != "trace" && !quarantine {
            continue;
        }
        let command = tree.literal(root, name);
        let id = tree.argument(command, "id", ArgType::Word);
        tree.executes(id, handler);
    }
    let alerts = tree.literal(root, "alerts");
    tree.executes(alerts, "antidupe.alerts");
    let limit = tree.argument(
        alerts,
        "limit",
        ArgType::Integer {
            min: 1,
            max: i32::MAX,
        },
    );
    tree.executes(limit, "antidupe.alerts");
}

/// Clears provenance stack ids recursively on a copied stack before minting.
pub fn clear_copied_ids(stack: &mut ItemStack) {
    stack.stack_id = StackId::NONE;
    // Components are shared between clones: copied out only for a stack that holds stacks.
    let nested = stack
        .extra
        .as_deref()
        .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
    if nested && let Some(data) = stack.extra.as_mut().map(std::sync::Arc::make_mut) {
        for (_, child) in &mut data.container {
            clear_copied_ids(child);
        }
        for child in &mut data.bundle_contents {
            clear_copied_ids(child);
        }
    }
}

/// Executes `/antidupe status|trace|quarantine|release|alerts`.
pub fn provenance(host: &mut dyn ProvenanceHost, id: &str, ctx: &Context) -> R<i32> {
    let unavailable = |host: &dyn ProvenanceHost| host.error("command.unknown.command", &[]);
    let Some(level) = host.required_permission() else {
        return Err(unavailable(host));
    };
    if host.source_permission() < level {
        return Err(unavailable(host));
    }
    if host.source_silent() {
        return Ok(0);
    }
    let Some(requester) = host.requester() else {
        return Err(unavailable(host));
    };
    let query = match id {
        "antidupe.status" => Query::Status,
        "antidupe.trace" | "antidupe.quarantine" | "antidupe.release" => {
            let Some(Arg::Str(raw)) = ctx.get("id") else {
                return Err(unavailable(host));
            };
            let parsed =
                if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16)
                } else {
                    raw.parse()
                };
            let parsed = parsed.map_err(|_| host.error("parsing.int.invalid", &[raw]))?;
            let stack = StackId::from_raw(parsed);
            match id {
                "antidupe.quarantine" => Query::Quarantine(stack),
                "antidupe.release" => Query::Release(stack),
                _ => Query::Trace(stack),
            }
        }
        "antidupe.alerts" => Query::Alerts {
            limit: match ctx.get("limit") {
                Some(Arg::Int(n)) => *n as usize,
                _ => 20,
            },
        },
        _ => return Err(unavailable(host)),
    };
    if matches!(query, Query::Quarantine(_) | Query::Release(_)) && !host.quarantine_enabled() {
        return Err(unavailable(host));
    }
    let Some(lines) = host.run_query(requester, &query) else {
        return Err(unavailable(host));
    };
    for line in lines {
        host.system_message(Text::literal(line));
    }
    Ok(1)
}
