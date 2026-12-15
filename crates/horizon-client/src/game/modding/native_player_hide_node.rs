//! `player_hide_node` (`ServerHost`): a vanish by a permission node. The hidden player is hidden
//! from everyone by level (`Hub::hidden` at `Hub::NODE_HIDDEN` and `Hub::node_hidden`, both shared
//! across every hub/region via `SharedNames`), and each viewer the node grants is told apart in
//! its tracker (`Tracker::sees_hidden`), which the player list and the entity tracker read.
//! Answers come from the answers the game keeps per player (`kept_node_answer`).
use super::Game;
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
        // Propagate to every hub of the server (with regions on, the other regions take it in on
        // their next tick or visibility sync and refresh their local viewers' `sees_hidden`).
        let _ = host.hub.set_node_hidden(uuid, node.cloned());
        let _ = host.hub.take_node_sight_dirty();
        self.node_hidden.clone_from(&host.hub.node_hidden);
        self.refresh_node_sight();
        true
    }

    /// Refreshes local viewers' `sees_hidden` sets when `Hub::sync_shared_names` (including inside
    /// `Hub::tick_level`) recorded a `node_hidden` change.
    pub(in crate::game) fn flush_dirty_node_sight(&mut self) {
        let dirty = if let Some(host) = self.lan.as_mut() {
            let dirty = host.hub.take_node_sight_dirty();
            if dirty {
                self.node_hidden.clone_from(&host.hub.node_hidden);
            }
            dirty
        } else {
            false
        };
        if dirty {
            self.refresh_node_sight();
        }
    }

    /// Takes in shared player name/hide changes another hub wrote since this one last looked, and
    /// refreshes local viewers' `sees_hidden` sets when `node_hidden` changed (before `sync_hidden`
    /// sends player-list updates, `/list`, or command suggestions).
    pub(in crate::game) fn sync_shared_player_visibility(&mut self) {
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.sync_shared_names();
        }
        self.flush_dirty_node_sight();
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
        let hidden: Vec<(u128, PermissionNode)> = host
            .hub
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
