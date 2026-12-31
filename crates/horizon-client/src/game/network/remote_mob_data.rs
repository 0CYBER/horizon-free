//! A server's mobs as their synched data has them: thin `Game` integration over
//! `horizon_client_gameplay::remote_mob_data`.
use super::Game;
use horizon_client::mobs::Species;
#[cfg(test)]
pub(super) use horizon_client_gameplay::remote_mob_data::apply;
pub(super) use horizon_client_gameplay::remote_mob_data::{apply_registry_data, client_defaults};
use horizon_protocol::entity_data::Value;

impl Game<'_> {
    /// SetEntityData for a mob of the server's, at `mob_at` in `mobs`.
    pub(super) fn remote_mob_data(&mut self, mob_at: Option<usize>, values: &[(u8, i32, Value)]) {
        let Some(r) = &self.remote else {
            return;
        };
        // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): a villager lies
        // in its bed the way the bed faces, or gets up.
        let bed = values.iter().find_map(|v| match v {
            (14, _, Value::OptPos(bed)) => Some(bed.map_or(0, |b| self.bed_facing(b))),
            _ => None,
        });
        let professions = r.professions.clone();
        if let Some(m) = mob_at.map(|i| &mut self.mobs[i]) {
            let stare_sound =
                super::villager_client::receive(m, values, &r.builtin, r.entity_id, &professions);
            apply_registry_data(m, values, &r.registries, self.world.game_time);
            if let Some(code) = bed
                && m.species() == Species::Villager
            {
                m.extra.ints[1] = code;
            }
            if let Some(at) = stare_sound {
                self.audio
                    .play_unshared("minecraft:entity.enderman.stare", Some(at), 2.5, 1.0);
            }
        }
    }
}

#[cfg(test)]
#[path = "remote_mob_data/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "remote_mob_data/camel_eating_tests.rs"]
mod camel_eating_tests;

#[cfg(test)]
#[path = "remote_mob_data/pet_pose_meta_tests.rs"]
mod pet_pose_meta_tests;
