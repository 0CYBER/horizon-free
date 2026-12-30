//! A player's name in every Tab list or in just one viewer's list.
use super::{Game, native_entity_view_data::network_encodable};
use horizon_client::text::Text;
use mod_api::{PlayerRef, TabListNameRefusal};

impl Game<'_> {
    /// Shows `name` for that player in everyone's Tab list, or the game's name again for
    /// None. False when the server list is unavailable, the handle is stale or the player
    /// isn't online.
    pub(super) fn player_set_list_name(&mut self, player: PlayerRef, name: Option<Text>) -> bool {
        // A fake player acting on itself is no one's Tab entry.
        let online = (self.native_acting_player() == Some(player) && !self.lan_acting_fake)
            || self.online_player_record(player).is_some()
            || self.far_of(player).is_some();
        if !online {
            return false;
        }
        let Some(host) = &mut self.lan else {
            return false;
        };
        host.hub.set_list_name(player.uuid(), name);
        true
    }

    pub(super) fn player_set_list_name_for(
        &mut self,
        viewer: PlayerRef,
        target: PlayerRef,
        name: Option<Text>,
    ) -> Result<(), TabListNameRefusal> {
        let conn = self
            .player_connection(viewer)
            .map_err(|_| TabListNameRefusal::Unavailable)?;
        if self.online_player_record(target).is_none() && self.far_of(target).is_none() {
            return Err(TabListNameRefusal::Unavailable);
        }
        let name = name.map(|text| horizon_client::scoreboard::component_tag(&text.component()));
        if name.as_ref().is_some_and(|tag| !network_encodable(tag)) {
            return Err(TabListNameRefusal::TooLarge);
        }
        let host = self.lan.as_ref().ok_or(TabListNameRefusal::Unavailable)?;
        host.hub.set_list_name_for(conn, target.uuid(), name)
    }
}
