//! Boolean node answers kept per player, for what the server decides ahead of a run: the command
//! paths a player's tree leaves out and the players a node hides from them. The handler is asked
//! once per (player, node) until the answers are dropped: a player's on their command-tree resend,
//! a join, a respawn or a level change, everyone's on an operator change or a server stop. A run of
//! a gated command asks again, so a stale answer only ever affects what the player is shown.

use super::Game;
use mod_api::{PermissionError, PermissionNode};
use std::collections::HashMap;

/// Each player's answers, by node name (only Boolean nodes are kept). Side: server.
#[derive(Default)]
pub(crate) struct NodeAnswerCache {
    answers: HashMap<u128, HashMap<String, bool>>,
}

impl NodeAnswerCache {
    /// The kept answer of `node` for `uuid`.
    pub(crate) fn get(&self, uuid: u128, node: &str) -> Option<bool> {
        self.answers.get(&uuid)?.get(node).copied()
    }

    /// Keeps `allowed` as the answer of `node` for `uuid`.
    pub(crate) fn insert(&mut self, uuid: u128, node: &str, allowed: bool) {
        self.answers
            .entry(uuid)
            .or_default()
            .insert(node.to_owned(), allowed);
    }

    /// Drops the answers of one player.
    pub(crate) fn forget(&mut self, uuid: u128) {
        self.answers.remove(&uuid);
    }

    /// Drops every answer.
    pub(crate) fn clear(&mut self) {
        self.answers.clear();
    }
}

/// Whether the answer allows: an error does not, and is logged with the node's name.
pub(crate) fn allows(node: &PermissionNode, answer: Result<bool, PermissionError>) -> bool {
    match answer {
        Ok(allowed) => allowed,
        Err(error) => {
            log::warn!(
                "Horizon: permission node `{}` failed ({error:?}); it is taken as not granted",
                node.name
            );
            false
        }
    }
}

impl Game<'_> {
    /// The Boolean `node`'s answer for `uuid`, from the kept answers or, the first time, from the
    /// selected handler (an error is kept as not granted). Side: server.
    pub(crate) fn kept_node_answer(&mut self, node: &PermissionNode, uuid: u128) -> bool {
        if let Some(allowed) = self.node_answers.get(uuid, &node.name) {
            return allowed;
        }
        // A resend the handler asks for runs once the answer is kept (`publishing`).
        self.publishing(|game| {
            let answer = game.permission_query_bool(node, uuid);
            // Asked inside another query, the answer fails as recursive: it says nothing of the
            // player, so it is not kept.
            let keep = !matches!(answer, Err(PermissionError::Recursive));
            let allowed = allows(node, answer);
            if keep {
                game.node_answers.insert(uuid, &node.name, allowed);
            }
            allowed
        })
    }

    /// Drops the kept answers of `uuid`, or of everyone, so the next decision asks the handler.
    pub(crate) fn forget_node_answers(&mut self, uuid: Option<u128>) {
        match uuid {
            Some(uuid) => self.node_answers.forget(uuid),
            None => self.node_answers.clear(),
        }
    }
}
