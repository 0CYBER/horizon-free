//! What a server mod's diagnostics read (a profiler's mob costs, PacketEvents' counters): the
//! time each mob type takes and each player's packets. Nothing is kept unless a mod asks.
use super::{Game, native_server::PlayerRead};
use horizon_client::lan::packet_counts;
use mod_api::{MobTickCost, OutboundQueue, PacketCount, PlayerRef};

impl Game<'_> {
    /// The mod's own mob tick sampling (`tick_profile::set_mod_sampling`), apart from the
    /// report's. False on a client.
    pub(super) fn mob_cost_sampling(&mut self, on: bool) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        super::tick_profile::set_mod_sampling(on);
        true
    }
    /// What the mod's sampling summed since the last call, costliest first. Empty on a client.
    pub(super) fn take_mob_costs(&mut self) -> Vec<MobTickCost> {
        if !self.is_logical_server() {
            return Vec::new();
        }
        super::tick_profile::take_mod()
            .into_iter()
            .map(|c| MobTickCost::new(c.dimension.to_owned(), c.kind, c.nanos, c.mob_ticks))
            .collect()
    }
    /// The server's packet counting switch (`packet_counts::set_counting`). False on a client.
    pub(super) fn count_packets(&mut self, on: bool) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        packet_counts::set_counting(on);
        true
    }
    /// The mod's watch on clientbound packet ids (`outgoing_watch::watch`). False on a client.
    pub(super) fn watch_outgoing_packets(&mut self, ids: &[i32], on: bool) -> bool {
        if !self.is_logical_server() {
            return false;
        }
        let owner = mod_api::content::crash::current_native_mod().unwrap_or_default();
        horizon_client::lan::outgoing_watch::watch_for(owner, ids, on);
        true
    }
    /// The server stopped: packet counting and the mod's mob sampling go off, so they cannot carry
    /// into a later server of this process.
    pub(in crate::game) fn stop_mod_diagnostics(&mut self) {
        packet_counts::set_counting(false);
        horizon_client::lan::outgoing_watch::clear();
        super::tick_profile::set_mod_sampling(false);
        self.stop_profiling();
    }
    /// `DiagnosticsHost::block_state_registry_size`: the states of the game's block table.
    pub(super) fn block_state_registry_size(&self) -> u32 {
        u32::try_from(self.res.behaviours().table.state_count()).unwrap_or(u32::MAX)
    }
    /// `DiagnosticsHost::biome_registry_size`: the biomes the world plays with.
    pub(super) fn biome_registry_size(&self) -> u32 {
        u32::try_from(world_biomes!(self).list.len()).unwrap_or(u32::MAX)
    }
    /// The packets waiting to leave a player's connection. None on a client, for a stale or
    /// unavailable player and for one with no connection.
    pub(super) fn player_outbound_queue(&self, player: PlayerRef) -> Option<OutboundQueue> {
        if !self.is_logical_server() {
            return None;
        }
        let conn = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.lan_acting?,
            PlayerRead::Guest(g) => g.conn,
        };
        let guest = self.lan.as_ref()?.hub.guest(conn)?;
        if guest.is_fake() {
            return None;
        }
        let (packets, bytes) = guest.sender.queued();
        Some(OutboundQueue::new(
            u32::try_from(packets).unwrap_or(u32::MAX),
            bytes as u64,
            guest.sender.flush_pending(),
        ))
    }
    /// A connected player's packet counts since the last take. None on a client, for a stale
    /// or unavailable player and for one with no connection.
    pub(super) fn player_take_packet_counts(
        &mut self,
        player: PlayerRef,
    ) -> Option<Vec<PacketCount>> {
        if !self.is_logical_server() {
            return None;
        }
        let conn = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.lan_acting?,
            PlayerRead::Guest(g) => g.conn,
        };
        let guest = self.lan.as_ref()?.hub.guest(conn)?;
        if guest.is_fake() {
            return None;
        }
        Some(
            guest
                .sender
                .packet_counts
                .take()
                .into_iter()
                .map(|(outbound, id, c)| PacketCount::new(outbound, id, c.packets, c.bytes))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;
    use horizon_client::lan::packet_counts;

    /// A guest's sent packets are counted while counting is on, taken once; the mod's mob
    /// sampling switches on and off with nothing sampled.
    #[test]
    #[ignore = "daily"]
    fn a_players_packets_are_counted_while_asked() {
        with_guests(|game| {
            let b = game.player(13).unwrap();
            assert!(game.count_packets(true));
            let sender = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .sender
                .clone();
            sender.send(vec![0x2b, 1, 2]);
            sender.send(vec![0x2b]);
            let counts = game.player_take_packet_counts(b).unwrap();
            assert!(game.count_packets(false));
            let ours = counts
                .iter()
                .find(|c| c.outbound && c.id == 0x2b)
                .expect("counted");
            assert_eq!((ours.packets, ours.bytes), (2, 4));
            assert!(game.player_take_packet_counts(b).unwrap().is_empty());
            sender.send(vec![0x2b]);
            assert!(game.player_take_packet_counts(b).unwrap().is_empty());
            assert!(!packet_counts::counting());
            assert!(game.mob_cost_sampling(true));
            assert!(game.mob_cost_sampling(false));
            assert!(game.take_mob_costs().is_empty());
        });
    }

    /// A connected player's outgoing queue is read as the connection reports it, and the registry
    /// sizes are the lengths of the tables the game plays with.
    #[test]
    #[ignore = "daily"]
    fn the_outbound_queue_and_the_registry_sizes_are_read_from_the_game() {
        with_guests(|game| {
            let b = game.player(13).unwrap();
            let sender = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .sender
                .clone();
            let queue = game.player_outbound_queue(b).expect("a connected player");
            let (packets, bytes) = sender.queued();
            assert_eq!(
                (queue.packets as usize, queue.bytes as usize),
                (packets, bytes)
            );
            assert_eq!(queue.flush_pending, sender.flush_pending());
            assert!(game.block_state_registry_size() > 20_000);
            assert!(game.biome_registry_size() >= 60);
        });
    }

    /// A server that stops with counting and sampling on leaves both off for the next one.
    #[test]
    #[ignore = "daily"]
    fn stopping_the_server_switches_the_diagnostics_off() {
        with_guests(|game| {
            assert!(game.count_packets(true));
            assert!(game.mob_cost_sampling(true));
            assert!(packet_counts::counting());
            game.stop_serving();
            assert!(!packet_counts::counting());
        });
    }
}
