use crate::game::Game;
use horizon_client::{lan::provenance::ProvenanceRequester, text::Text};
use horizon_core::provenance::Query;
use horizon_gameplay::commands::provenance::ProvenanceHost;

impl ProvenanceHost for Game<'_> {
    fn required_permission(&self) -> Option<u8> {
        Some(self.lan.as_ref()?.hub.provenance()?.alert_level().max(1))
    }
    fn source_permission(&self) -> u8 {
        self.ui.registries.permission
    }
    fn source_silent(&self) -> bool {
        self.command_source.is_some_and(|source| source.silent)
    }
    fn requester(&self) -> Option<ProvenanceRequester> {
        let host = self.lan.as_ref()?;
        if let Some(conn) = self.lan_acting {
            let guest = host
                .hub
                .guest(conn)
                .filter(|g| host.hub.ops.contains_key(&g.uuid))?;
            Some(ProvenanceRequester::Guest {
                conn,
                uuid: guest.uuid,
            })
        } else if !self.rcon_source
            && self.command_source.is_some_and(|source| {
                !source.origin_player && source.block.is_none() && source.cart.is_none()
            })
        {
            Some(ProvenanceRequester::Console)
        } else {
            None
        }
    }
    fn quarantine_enabled(&self) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|host| host.hub.quarantine_enabled())
    }
    fn run_query(&mut self, requester: ProvenanceRequester, query: &Query) -> Option<Vec<String>> {
        let host = self.lan.as_mut()?;
        host.hub
            .query_provenance(requester, query)
            .map(|report| report.lines)
    }
    fn system_message(&mut self, message: Text) {
        Game::system_message(self, message);
    }
}
