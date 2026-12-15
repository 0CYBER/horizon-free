//! `player_resend_command_tree` (`ServerHost`): one online player gets their command tree again,
//! with the mods' say on it, for a mod whose answers about that player have changed. The node
//! answers the game kept for that player are dropped first and asked again.
use super::Game;
use mod_api::{PlayerRef, PlayerWorldRefusal as Refusal};

impl Game<'_> {
    /// `Commands.sendCommands` to one player: the tree their permission level may use, with the
    /// mods' say on it (as `resend_commands_filtered` gives every player). Only that player is
    /// sent a packet. A stale or unknown player is `Stale`, a fake one `NoConnection`, a client
    /// `Client`; nothing is sent to anyone then. Asked while a permission query is answered or
    /// while the trees are decided (`player_commands_sent`), it is done once that ends. With
    /// regions on, a player held by another region gets their tree from their owning region at
    /// the start of its next tick.
    pub(super) fn player_resend_command_tree(&mut self, player: PlayerRef) -> Result<(), Refusal> {
        match self.player_connection(player) {
            Ok(conn) => self.resend_command_tree_here(player, conn),
            Err(Refusal::Stale) => self.resend_command_tree_far(player),
            Err(other) => Err(other),
        }
    }

    fn resend_command_tree_here(&mut self, player: PlayerRef, conn: u32) -> Result<(), Refusal> {
        let placed = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn))
            .is_some_and(|guest| guest.placed);
        if !placed {
            return Err(Refusal::Stale);
        }
        // Asked while a permission query is answered (a handler resending from its answer) or while
        // the trees are decided (`player_commands_sent`): the resend waits until that ends
        // (`run_deferred_tree_resends`), so it asks no node inside the running query and what that
        // pass decided is asked again. Asks for one player meanwhile make one resend.
        if self.permission_query_state.is_active() || self.native_commands.filtering {
            if !self.native_commands.deferred_resends.contains(&player) {
                self.native_commands.deferred_resends.push(player);
            }
            return Ok(());
        }
        // The answers kept for this player are asked again: the resend is how a mod says they
        // changed. What the player sees of node-hidden players follows them. One publication: a
        // resend asked while the tree is decided waits until this one is sent.
        self.publishing(|game| -> Result<(), Refusal> {
            game.forget_node_answers(Some(player.uuid()));
            game.refresh_node_sight();
            game.native_filter_commands(Some(conn));
            let host = game.lan.as_ref().ok_or(Refusal::Stale)?;
            let index = host
                .hub
                .guests
                .connection_index(conn)
                .ok_or(Refusal::Stale)?;
            host.hub.send_commands(index);
            Ok(())
        })
    }

    /// Forwards a command-tree resend for a player held by another region to their owning region.
    fn resend_command_tree_far(&mut self, player: PlayerRef) -> Result<(), Refusal> {
        if self.far_of(player).is_none() {
            return Err(Refusal::Stale);
        }
        if self.permission_query_state.is_active() || self.native_commands.filtering {
            if !self.native_commands.deferred_resends.contains(&player) {
                self.native_commands.deferred_resends.push(player);
            }
            return Ok(());
        }
        // Drop any answers this game kept for the player too, then let their owning region drop
        // its own, refilter and send the tree at the start of its next tick.
        self.forget_node_answers(Some(player.uuid()));
        if self.forward_to_far_player(player.uuid(), move |owner| {
            if let Ok(conn) = owner.player_connection(player) {
                let _ = owner.resend_command_tree_here(player, conn);
            }
        }) {
            Ok(())
        } else {
            Err(Refusal::Stale)
        }
    }

    /// Runs `update`, a node decision with the state it commits (a kept answer, a tree's paths,
    /// the node sight), as one publication: a resend or a sight refresh a handler asks for while
    /// it runs waits until the outermost publication has committed, then runs, so it neither
    /// sees the older state half written nor is overwritten by it.
    pub(in crate::game) fn publishing<R>(&mut self, update: impl FnOnce(&mut Self) -> R) -> R {
        self.native_commands.publishing += 1;
        // A mod's panic unwinds through here: the count must not stay raised for later answers.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| update(self)));
        self.native_commands.publishing -= 1;
        match done {
            Ok(value) => {
                self.run_deferred_tree_resends();
                value
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Does what a permission answer or a tree pass asked for meanwhile, once none runs and no
    /// decision is being published: the deferred tree resends and node sight refresh. A resend
    /// asked again for a player this batch served is dropped, so a handler or a
    /// `player_commands_sent` listener that resends on every answer cannot loop; one asked for
    /// another player, and a sight refresh asked meanwhile, stay for the next pass (the next tick
    /// at the latest).
    pub(in crate::game) fn run_deferred_tree_resends(&mut self) {
        let state = &self.native_commands;
        if (state.deferred_resends.is_empty() && !state.deferred_sight)
            || state.resending
            || state.filtering
            || state.publishing > 0
            || self.permission_query_state.is_active()
        {
            return;
        }
        self.native_commands.resending = true;
        let players = std::mem::take(&mut self.native_commands.deferred_resends);
        let sight = std::mem::take(&mut self.native_commands.deferred_sight);
        // A mod's panic unwinds through here: the flag must not stay set for later answers.
        let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if sight {
                self.refresh_node_sight();
            }
            for &player in &players {
                // A player who left meanwhile is refused, and skipped.
                let _ = self.player_resend_command_tree(player);
            }
        }));
        self.native_commands.resending = false;
        let asked = std::mem::take(&mut self.native_commands.deferred_resends);
        let (repeats, others): (Vec<_>, Vec<_>) = asked
            .into_iter()
            .partition(|player| players.contains(player));
        self.native_commands.deferred_resends = others;
        if !repeats.is_empty() {
            log::warn!(
                "Horizon: {} command tree resend(s) asked again for players the deferred ones were sent to were dropped",
                repeats.len()
            );
        }
        if let Err(payload) = sent {
            std::panic::resume_unwind(payload);
        }
    }
}
