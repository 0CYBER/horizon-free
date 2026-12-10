//! `player_hide_node` (`ServerHost`): a vanish by a permission node. The hidden player is hidden
//! from everyone by level (`Hub::hidden` at `Hub::NODE_HIDDEN`), and each viewer the node grants is told
//! apart in its tracker (`Tracker::sees_hidden`), which the player list and the entity tracker
//! read. Answers come from the answers the game keeps per player (`kept_node_answer`).
use super::Game;
use horizon_client::lan::hub::Hub;
use mod_api::{PermissionNode, PermissionValueType, PlayerRef};

impl Game<'_> {
    /// Hides `player` from every player `node` does not grant, or shows them again (None). False
    /// for a node that is not Boolean, a stale world epoch and on a client.
    pub(super) fn player_hide_node(
        &mut self,
        player: PlayerRef,
        node: Option<&PermissionNode>,
    ) -> bool {
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return false;
        }
        if node.is_some_and(|node| node.value_type != PermissionValueType::Boolean) {
            return false;
        }
        let uuid = player.uuid();
        let Some(host) = &mut self.lan else {
            return false;
        };
        match node {
            Some(node) => {
                host.hub.hidden.insert(uuid, Hub::NODE_HIDDEN);
                self.node_hidden.insert(uuid, node.clone());
            }
            None => {
                // Only a node hide is cleared: a level a mod set with `player_hide` is its own.
                if self.node_hidden.remove(&uuid).is_some() {
                    host.hub.hidden.remove(&uuid);
                }
            }
        }
        self.refresh_node_sight();
        true
    }

    /// Sets, for each online player, the node-hidden players their answers let them see. The
    /// hub's next tick sends the player lists and the tracker follows. Nothing is asked while no
    /// player is hidden by a node. Side: server.
    pub(in crate::game) fn refresh_node_sight(&mut self) {
        // Inside a permission answer (a handler hiding a player) the viewers' nodes cannot be
        // asked: the sight is refreshed once the query ends (`run_deferred_tree_resends`).
        if self.permission_query_state.is_active() {
            self.native_commands.deferred_sight = true;
            return;
        }
        // A resend the handler asks for runs once every viewer's sight is set (`publishing`).
        self.publishing(|game| game.set_node_sight());
    }

    /// `refresh_node_sight`'s pass, once the viewers' nodes can be asked.
    fn set_node_sight(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let viewers: Vec<(u32, u128)> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.participates_online() && (g.placed || g.held))
            .map(|g| (g.conn, g.uuid))
            .collect();
        let hidden: Vec<(u128, PermissionNode)> = self
            .node_hidden
            .iter()
            .map(|(uuid, node)| (*uuid, node.clone()))
            .collect();
        for (conn, viewer) in viewers {
            let mut sees = horizon_client::fast_hash::FxHashSet::default();
            for (target, node) in &hidden {
                if *target != viewer && self.kept_node_answer(node, viewer) {
                    sees.insert(*target);
                }
            }
            if let Some(host) = self.lan.as_mut() {
                let _ = host.hub.update_guest(conn, |g| {
                    if g.tracker.set_sees_hidden(sees) {
                        // Its entity pairs are checked again on the next sweep.
                        g.moved = true;
                    }
                });
            }
        }
    }
}
