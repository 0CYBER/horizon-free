//! The tab list's entries as the client holds them, for reads that must not change them.

use super::{OwnProfile, Remote};
use horizon_client::tab_list::TabPlayer;
use horizon_protocol::packets::play;

impl Remote {
    /// The listed players (`ClientPacketListener.getListedOnlinePlayers`), in no order:
    /// `tab_list::sorted_players` gives the overlay's.
    pub(in crate::game) fn listed_tab_players(&self) -> Vec<TabPlayer> {
        self.listed
            .iter()
            .filter_map(|uuid| self.tab_players.get(uuid).cloned())
            .collect()
    }

    /// Whether the server lists this player in the Tab overlay.
    pub(in crate::game) fn is_listed(&self, uuid: u128) -> bool {
        self.listed.contains(&uuid)
    }

    /// The local player's tab list entry as a recording keeps it (their name, game mode and
    /// skin under the recorder id), for the snapshot a recording starts with. `None` while the
    /// session has no name for them.
    pub(in crate::game) fn recorder_tab_entry(&self) -> Option<play::Clientbound> {
        let name = self
            .tab_players
            .get(&self.profile)
            .map(|t| t.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.profile_name);
        if name.is_empty() {
            return None;
        }
        // The textures live rendering draws on them (`update_remote_skins`): the server's, with
        // the account's own filling the skin or cape the server names none of. The launcher's
        // offline skin and cape are images with no URL to keep.
        let account = match &self.own_profile {
            OwnProfile::Done(Some(t)) => Some(t),
            _ => None,
        };
        let textures = match (self.skin_textures.get(&self.profile), account) {
            (Some(server), Some(account)) => {
                let mut textures = server.textures.clone();
                super::skins::fill_from_account(&mut textures, account);
                Some(textures)
            }
            (Some(textures), None) => Some(textures.textures.clone()),
            (None, Some(textures)) => Some(textures.clone()),
            (None, None) => None,
        };
        Some(horizon_client::studio::recorder::recorder_entry(
            name,
            self.game_mode,
            textures.as_ref(),
        ))
    }
}

impl Remote {
    /// The listed players' skins as the Tab overlay draws them: each player's resolved skin
    /// texture path, whether it uses the slim model, and whether the overlay draws its hat
    /// layer, in no order. A skin still downloading reads as the profile's default
    /// (`tab_list::default_skin`), as the overlay draws it.
    pub(in crate::game) fn listed_player_skins(&self) -> Vec<(u128, String, bool, bool)> {
        self.listed
            .iter()
            .map(|uuid| {
                let skin = self.skins.get(uuid).map_or_else(
                    || horizon_client::tab_list::default_skin(*uuid).to_owned(),
                    |skin| skin.clone(),
                );
                // The resolved skin's model is the one `update_remote_skins`
                // kept (`skin_slim`): the textures' `slim`, plus the local
                // player's launcher offline skin and signed-in account skin,
                // which `skin_textures` never holds.
                let slim = match self.skins.get(uuid) {
                    Some(_) => self.skin_slim.contains(uuid),
                    None => skin.contains("/slim/"),
                };
                // The same per-player state `face` reads in the overlay. A listed
                // UUID with no tab entry yet gets `TabPlayer::new`'s default.
                let show_hat = self
                    .tab_players
                    .get(uuid)
                    .is_none_or(|player| player.show_hat);
                (*uuid, skin, slim, show_hat)
            })
            .collect()
    }
}
