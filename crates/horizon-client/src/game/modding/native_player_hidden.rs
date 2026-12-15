//! `player_hidden`: reads back what `player_hide` set.
use super::Game;
use mod_api::PlayerRef;

impl Game<'_> {
    /// The level `player_hide` hides the player from, None when shown. The outer None is a
    /// stale world epoch or a client.
    pub(super) fn player_hidden(&self, player: PlayerRef) -> Option<Option<u8>> {
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return None;
        }
        let host = self.lan.as_ref()?;
        // A node hide is kept in the hub at `Hub::NODE_HIDDEN` (254); it reads as 255, nobody by
        // level, so a real level-254 hide still reads 254.
        if host.hub.node_hidden.contains_key(&player.uuid()) {
            return Some(Some(u8::MAX));
        }
        Some(host.hub.hidden.get(&player.uuid()).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_guest_turn_tests::with_guests;

    /// What `player_hide` sets reads back, by UUID, until it is shown again.
    #[test]
    #[ignore = "daily"]
    fn player_hidden_reads_back_the_hide_level() {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            let b = game.player(13).unwrap();
            assert_eq!(game.player_hidden(a), Some(None));
            assert!(game.player_hide(a, Some(2)));
            assert_eq!(game.player_hidden(a), Some(Some(2)));
            assert_eq!(game.player_hidden(b), Some(None));
            assert!(game.player_hide(a, None));
            assert_eq!(game.player_hidden(a), Some(None));
            let stale = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(a.entity().epoch().get() + 1),
                    a.entity().id(),
                ),
                a.uuid(),
            );
            assert_eq!(game.player_hidden(stale), None);
        });
    }

    /// A node hide reads as level 255 (nobody by level), as `player_hide_node` documents; a
    /// level hide at 254 still reads 254.
    #[test]
    #[ignore = "daily"]
    fn a_node_hide_reads_as_level_255_and_a_level_254_hide_as_254() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_guests(|game| {
                game.build_registries();
                game.gather_permission_nodes("");
                let a = game.player(12).unwrap();
                let node = mod_api::PermissionNode::new(
                    "staff.see",
                    mod_api::PermissionValueType::Boolean,
                );
                assert!(game.player_hide_node(a, Some(&node)));
                assert_eq!(game.player_hidden(a), Some(Some(255)));
                assert!(game.player_hide(a, Some(254)));
                assert_eq!(game.player_hidden(a), Some(Some(254)));
            })
        });
    }
}
