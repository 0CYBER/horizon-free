// Entity metadata, variant IDs, effects, freeze/raider state, and mob equipment sync.
// Re-exported from `horizon_client_gameplay::remote_mob_data::entity_meta`.
#[cfg(test)]
pub(super) use horizon_client_gameplay::remote_mob_data::entity_meta::mob_raider_meta;
pub(super) use horizon_client_gameplay::remote_mob_data::entity_meta::{
    entity_uuid, mob_effect_meta, mob_freeze_meta, mob_meta_sync,
};
use horizon_client_gameplay::remote_mob_data::entity_meta::{mob_effects, mob_equipment};
