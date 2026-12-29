//! The players' viewed areas (arismoko/horizon#3716, `lan::viewed_levels`) in the level in place: the squares
//! `Streaming.extra` keeps loaded for them (`lan_update_streaming`) and their own tickets
//! (`Sources::viewed`). Neither goes through the forced chunks or the mods' chunk tickets. With no
//! area on the server both are empty, without allocating.
use super::{Game, LanHost};
use horizon_client::ticket_levels::ViewedTicket;
use horizon_world::worldgen::decoration_order::PlayerChunks;

impl LanHost {
    pub(in crate::game) fn staff_vanished(&self, uuid: u128) -> bool {
        self.hub.staff_vanished(uuid)
    }

    /// Staff observers stream their view even when ordinary spectators cannot generate chunks.
    pub(in crate::game) fn loading_chunks(&self, rule: bool) -> impl Iterator<Item = (i32, i32)> {
        self.hub.loading_chunks(move |g| {
            crate::game::game_mode::loads_chunks(rule, g.spectator()) || self.staff_vanished(g.uuid)
        })
    }

    /// Every guest by connection, with their chunks if they load level `dimension`
    /// ([`Self::loading_chunks`], without a mod's view centre).
    pub(in crate::game) fn loading_players(
        &self,
        dimension: &str,
        rule: bool,
    ) -> impl Iterator<Item = (u32, Option<PlayerChunks>)> {
        self.hub.guests.simulation_iter().map(move |g| {
            let loads = g.watches_level(dimension)
                && (crate::game::game_mode::loads_chunks(rule, g.spectator())
                    || self.staff_vanished(g.uuid));
            let chunks = || PlayerChunks {
                at: g.chunk(),
                tickets: g.ticket_chunk(),
            };
            (g.conn, loads.then(chunks))
        })
    }
}

impl Game<'_> {
    /// During a guest turn the guest also occupies the local player slot.
    pub(in crate::game) fn acting_view_only(&self) -> bool {
        self.lan_acting_uuid
            .is_some_and(|uuid| self.staff_vanished(uuid))
    }

    /// The squares the areas in the level in place keep loaded and generated.
    pub(super) fn viewed_extra(&self) -> Vec<((i32, i32), i32)> {
        self.lan
            .as_ref()
            .map_or_else(Vec::new, |h| h.hub.viewed_extra(self.dim.id()))
    }

    /// The areas' tickets in the level in place.
    pub(in crate::game) fn viewed_tickets(&self) -> Vec<ViewedTicket> {
        self.lan
            .as_ref()
            .map_or_else(Vec::new, |h| h.hub.viewed_tickets(self.dim.id()))
    }
}
