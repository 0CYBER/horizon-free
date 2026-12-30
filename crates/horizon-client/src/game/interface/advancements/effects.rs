use super::{Game, adv};
use std::sync::Arc;

impl Game<'_> {
    /// Progress is already recorded. A listener may replace it, reload the
    /// tree or revoke and complete this advancement again during its vote.
    pub(super) fn allow_advancement_effects(&mut self, uuid: u128, a: &adv::Advancement) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::PlayerAdvancementEffects) {
            return true;
        }
        let (Some(player), Ok(id)) = (self.player(uuid), mod_api::Identifier::parse(&a.id)) else {
            return true;
        };
        let tree = Arc::clone(&self.adv.tree);
        let mut canceled = false;
        let eligible = self.with_pending_completion(uuid, a, true, |game| {
            game.native_player_advancement_effects(player, &id, &mut canceled);
        });
        if !eligible || self.player(uuid) != Some(player) || !Arc::ptr_eq(&tree, &self.adv.tree) {
            return false;
        }
        // The hub owns first-tick and reload progress for a player outside
        // their turn. It rechecks completion and sends a reset without toasts.
        if self.lan_acting_uuid == Some(uuid) {
            if !self.adv.progress.done(a) {
                return false;
            }
            if let Some(conn) = self.lan_acting
                && let Some(host) = self.lan.as_mut()
                && let Some(&index) = tree.by_id.get(&a.id)
            {
                host.hub.guests.update_connection(conn, |guest| {
                    if canceled {
                        guest.quiet_advancements.insert(index);
                    } else {
                        // A revoke and a new grant can share one flush.
                        guest.quiet_advancements.remove(&index);
                    }
                });
            }
        }
        !canceled
    }
}
