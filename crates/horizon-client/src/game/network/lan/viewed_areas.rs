//! The players' viewed areas (arismoko/horizon#3716, `lan::viewed_levels`) in the level in place: the squares
//! `Streaming.extra` keeps loaded for them (`lan_update_streaming`) and their own tickets
//! (`Sources::viewed`). Neither goes through the forced chunks or the mods' chunk tickets. With no
//! area on the server both are empty, without allocating.
use super::{Game, LanHost};
use horizon_client::ticket_levels::ViewedTicket;
use horizon_world::worldgen::decoration_order::PlayerChunks;

/// A bot's simulation inputs can cross a region boundary. Its handle, inventory
/// and actions stay in the server game where the mod created it.
#[derive(Clone)]
pub(in crate::game) struct PresentFake {
    pub(in crate::game) conn: u32,
    pub(in crate::game) at: (i32, i32),
    pub(in crate::game) player: crate::game::natural_spawning::LevelPlayer,
    pub(in crate::game) presence: mod_api::FakePlayerPresence,
    dimension: horizon_core::LevelName,
}

impl LanHost {
    pub(in crate::game) fn present_fakes_in(
        &self,
        dimension: &str,
    ) -> impl Iterator<Item = PresentFake> {
        self.hub
            .guests
            .present_fakes_in(dimension)
            .map(|g| PresentFake {
                conn: g.conn,
                at: g.chunk(),
                player: crate::game::natural_spawning::LevelPlayer::guest(g),
                presence: g.fake_presence,
                dimension: g.dimension,
            })
            .chain(
                self.region_fakes
                    .iter()
                    .filter(move |p| p.dimension == dimension)
                    .cloned(),
            )
    }

    /// A connectionless player never acknowledges a teleport, so its tickets
    /// and streaming centre both follow its current chunk immediately.
    pub(in crate::game) fn fake_chunk_loaders(
        &self,
        dimension: &str,
        rule: bool,
    ) -> impl Iterator<Item = PresentFake> {
        self.present_fakes_in(dimension).filter(move |p| {
            p.presence.chunk_tickets
                && crate::game::game_mode::loads_chunks(rule, p.player.spectator)
        })
    }

    pub(in crate::game) fn staff_vanished(&self, uuid: u128) -> bool {
        self.hub.staff_vanished(uuid)
    }

    /// Staff observers stream their view even when ordinary spectators cannot generate chunks.
    pub(in crate::game) fn loading_chunks(&self, rule: bool) -> impl Iterator<Item = (i32, i32)> {
        self.hub
            .loading_chunks(move |g| {
                crate::game::game_mode::loads_chunks(rule, g.spectator())
                    || self.staff_vanished(g.uuid)
            })
            .chain(
                self.fake_chunk_loaders(&self.hub.config.dimension, rule)
                    .map(|p| p.at),
            )
    }

    /// Every guest by connection, with their chunks if they load level `dimension`
    /// ([`Self::loading_chunks`], without a mod's view centre).
    pub(in crate::game) fn loading_players(
        &self,
        dimension: &str,
        rule: bool,
    ) -> impl Iterator<Item = (u32, Option<PlayerChunks>)> {
        self.hub
            .guests
            .simulation_iter()
            .map(move |g| {
                let loads = g.watches_level(dimension)
                    && (crate::game::game_mode::loads_chunks(rule, g.spectator())
                        || self.staff_vanished(g.uuid));
                let chunks = || PlayerChunks {
                    at: g.chunk(),
                    tickets: g.ticket_chunk(),
                };
                (g.conn, loads.then(chunks))
            })
            .chain(self.fake_chunk_loaders(dimension, rule).map(|p| {
                (
                    p.conn,
                    Some(PlayerChunks {
                        at: p.at,
                        tickets: p.at,
                    }),
                )
            }))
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
