//! Whether one player's client is shown another, by the rules the entity tracker follows, and a
//! block-change acknowledgement and a block shown to one player.
use super::{Game, native_server::PlayerRead};
use horizon_client::lan::{guest::Guest, player_shown::player_shown};
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::registry::BlockStateId;
use mod_api::{LevelRef, PlayerRef, PlayerWorldRefusal as Refusal};

/// `BlockPos.asLong` packs x and z in 26 signed bits and y in 12: a value outside wraps.
const HORIZONTAL: std::ops::Range<i32> = -(1 << 25)..(1 << 25);
const VERTICAL: std::ops::Range<i32> = -(1 << 11)..(1 << 11);

impl Game<'_> {
    pub(super) fn server_define_terrain_view(
        &mut self,
        id: u32,
        rules: &mod_api::TerrainView,
    ) -> Result<(), mod_api::TerrainViewError> {
        use mod_api::{TerrainViewError, content::crash::current_native_mod};
        let owner = current_native_mod().ok_or(TerrainViewError::Unavailable)?;
        if !self.is_logical_server() {
            return Err(TerrainViewError::Unavailable);
        }
        let index =
            super::api_values::block_state::current().map_err(|_| TerrainViewError::Unavailable)?;
        let host = self.lan.as_mut().ok_or(TerrainViewError::Unavailable)?;
        host.hub.define_terrain_view(owner, id, rules, |state| {
            index.to_engine(state).ok().map(|s| s.0)
        })
    }

    pub(super) fn player_set_terrain_view(
        &mut self,
        player: u128,
        dimension: &str,
        view: Option<u32>,
    ) -> Result<(), mod_api::TerrainViewError> {
        use mod_api::{TerrainViewError, content::crash::current_native_mod};
        let owner = current_native_mod().ok_or(TerrainViewError::Unavailable)?;
        if !self.is_logical_server() {
            return Err(TerrainViewError::Unavailable);
        }
        if dimension.len() > 256 || mod_api::Identifier::parse_namespaced(dimension).is_none() {
            return Err(TerrainViewError::UnknownView);
        }
        let host = self.lan.as_mut().ok_or(TerrainViewError::Unavailable)?;
        let conn = host
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == player && g.participates_online())
            .map(|g| g.conn)
            .or_else(|| host.hub.far_player(player).map(|f| f.conn))
            .ok_or(TerrainViewError::Unavailable)?;
        host.hub.set_terrain_view(conn, dimension, owner, view)
    }

    /// Whether a mod's terrain view (`player_set_terrain_view`) hides blocks from this player in
    /// the level they are in: the case the anti-xray mods build on `server_define_terrain_view`.
    /// None for a stale, offline or fake player and on a client.
    pub(super) fn player_anti_xray_active(&self, player: PlayerRef) -> Option<bool> {
        let host = self.lan.as_ref()?;
        if let Ok(guest) = self.listed_guest(player) {
            return Some(host.hub.terrain_protected(guest.conn, &guest.dimension));
        }
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return None;
        }
        let far = host
            .hub
            .far_player(player.uuid())
            .filter(|f| f.entity_id == player.entity().id())?;
        let dim = far.place.as_ref()?.dimension.as_str();
        Some(host.hub.terrain_protected(far.conn, dim))
    }

    /// The server's record of a player in its list, by handle.
    fn listed_guest(&self, player: PlayerRef) -> Result<&Guest, Refusal> {
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return Err(Refusal::Stale);
        }
        let guests = &self.lan.as_ref().ok_or(Refusal::Stale)?.hub.guests;
        let index = guests
            .identity_index(player.uuid(), player.entity().id())
            .ok_or(Refusal::Stale)?;
        let guest = &guests[index];
        if guest.is_fake() {
            Err(Refusal::NoConnection)
        } else if guest.placed {
            Ok(guest)
        } else {
            Err(Refusal::Stale)
        }
    }
    /// The connection of a player a client stands behind, in their turn or out of it.
    pub(super) fn player_connection(&self, player: PlayerRef) -> Result<u32, Refusal> {
        if !self.is_logical_server() {
            return Err(Refusal::Client);
        }
        let conn = match self.player_handle_read(player).ok_or(Refusal::Stale)? {
            PlayerRead::Acting { .. } => self.lan_acting.ok_or(Refusal::NoConnection)?,
            PlayerRead::Guest(g) if !g.is_fake() => g.conn,
            PlayerRead::Guest(_) => return Err(Refusal::NoConnection),
        };
        let guest = self.lan.as_ref().and_then(|lan| lan.hub.guest(conn));
        match guest {
            Some(guest) if !guest.is_fake() => Ok(conn),
            Some(_) => Err(Refusal::NoConnection),
            None => Err(Refusal::Stale),
        }
    }
    /// `ackBlockChangesUpTo` for a connected player: the hub's pending ack, sent after the
    /// next tick's block changes.
    pub(super) fn player_ack_block_changes(
        &mut self,
        player: PlayerRef,
        sequence: i32,
    ) -> Result<(), Refusal> {
        let conn = self.player_connection(player)?;
        if sequence < 0 {
            return Err(Refusal::NegativeSequence { sequence });
        }
        let host = self.lan.as_ref().ok_or(Refusal::Stale)?;
        host.hub.ack(conn, sequence);
        Ok(())
    }
    /// `Player.sendBlockChange`: one `BlockUpdate` to that player's client, now.
    pub(super) fn player_show_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), Refusal> {
        let conn = self.player_connection(player)?;
        let [x, y, z] = pos;
        if !(HORIZONTAL.contains(&x) && VERTICAL.contains(&y) && HORIZONTAL.contains(&z)) {
            return Err(Refusal::PositionNotSendable { pos });
        }
        if self.pack.assets.registry.state(state).is_none() {
            return Err(Refusal::UnknownState);
        }
        let guest = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn))
            .ok_or(Refusal::Stale)?;
        guest.send(&C::BlockUpdate(play::BlockUpdate {
            pos,
            state: state.0 as i32,
        }));
        Ok(())
    }
    /// The block the world has at `pos` now, sent to the player alone (`player_show_block`
    /// with that state). Nothing is written; the level must be the one in place, as
    /// `player_place_block` requires.
    pub(super) fn player_revert_block_change(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<(), Refusal> {
        if !self.is_logical_server() {
            return Err(Refusal::Client);
        }
        if self.native_level_world(level).is_none() {
            return Err(Refusal::StaleLevel);
        }
        if level.dimension() != self.dim.key() {
            return Err(Refusal::OtherLevel);
        }
        // The level in place must also be the target player's: a guest standing in another
        // dimension is not sent this world's block. (A handle with no connection falls
        // through to `player_show_block`'s own refusal below.)
        if let Ok(conn) = self.player_connection(player)
            && let Some(guest) = self.lan.as_ref().and_then(|lan| lan.hub.guest(conn))
            && guest.dimension != self.dim.id()
        {
            return Err(Refusal::OtherLevel);
        }
        let [x, y, z] = pos;
        if !self.world.shape.contains_y(y) {
            return Err(Refusal::OutOfWorld { pos });
        }
        if !self.world.loaded(x, z) {
            return Err(Refusal::NotLoaded { pos });
        }
        let state = self.world.block(x, y, z);
        self.player_show_block(player, pos, state)
    }
    /// `ServerPlayer.broadcastToPlayer` of `target` for `viewer` (`lan::player_shown`).
    pub(super) fn player_sees(
        &self,
        viewer: PlayerRef,
        target: PlayerRef,
    ) -> Result<bool, Refusal> {
        if !self.is_logical_server() {
            return Err(Refusal::Client);
        }
        let (v, t) = (self.listed_guest(viewer)?, self.listed_guest(target)?);
        if v.uuid == t.uuid {
            return Ok(true);
        }
        // The tracker's own level (`Hub::tracker_hidden`): also everyone's while the target is being sent
        // again, as the player list (`Hub::sees`) hides it then.
        let hidden = self
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.tracker_hidden(t.uuid));
        // `entity_set_visible_to` hid the target from this viewer alone.
        if v.tracker.entity_hidden(t.uuid) {
            return Ok(false);
        }
        // A target hidden by a permission node is shown to the viewers it grants; not while it
        // is being sent again.
        let (refreshing, node_hidden) = self.lan.as_ref().map_or((false, false), |lan| {
            (
                lan.hub.is_refreshing(t.uuid),
                lan.hub.node_hidden.contains_key(&t.uuid),
            )
        });
        let hidden =
            hidden.filter(|_| refreshing || !(node_hidden && v.tracker.sees_hidden(t.uuid)));
        Ok(player_shown(
            v.spectator(),
            v.permission,
            t.spectator(),
            t.watching,
            hidden,
        ))
    }
}
