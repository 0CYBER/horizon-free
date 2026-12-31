use super::*;

impl Game<'_> {
    /// `PlayerAdvancements.save`: the existing network player's advancement file.
    pub(in crate::game) fn save_guest_advancements(
        &self,
        host: &LanHost,
        guest: &horizon_client::lan::guest::Guest,
        full: bool,
    ) {
        if guest.advancements_read_failed
            || !guest.placed
            || guest.released
            || !guest.participates_in_player_simulation()
            || self.adv.tree.list.is_empty()
            || self.region_abandoned()
        {
            return;
        }
        let Some(uuid) = self.records_uuid(host, guest.uuid) else {
            return;
        };
        // A LAN guest can also write the file the owner inherited from an earlier player.
        let full = full
            || host.owner.as_ref().is_some_and(|owner| {
                self.level.player_uuid == Some(uuid) && playerdata::uuid_ints(owner.uuid) != uuid
            });
        let path = super::stats::player_json(&self.world_root, "advancements", uuid);
        let json = guest
            .advancements
            .to_json(&self.adv.tree, horizon_world::WORLD_DATA_VERSION);
        let abandoned = self.regions.abandoned.as_deref();
        if let Err(e) = guest.advancement_save.write(&path, &json, abandoned, full) {
            log::warn!("{} is not saved: {e}", path.display());
        }
    }
    /// `PlayerAdvancements.save` and `ServerStatsCounter.save` of a network player.
    pub(in crate::game) fn save_guest_records(
        &self,
        host: &LanHost,
        guest: &horizon_client::lan::guest::Guest,
        full: bool,
    ) {
        if !guest.placed
            || guest.released
            || !guest.participates_in_player_simulation()
            || self.adv.tree.list.is_empty()
            || self.region_abandoned()
        {
            return;
        }
        let Some(uuid) = self.records_uuid(host, guest.uuid) else {
            return;
        };
        self.save_guest_advancements(host, guest, full);
        if let Some(play) = host.play.get(&guest.conn) {
            play.stats.write_fenced(
                &super::stats::player_json(&self.world_root, "stats", uuid),
                self.regions.abandoned.as_deref(),
                full,
            );
        }
    }
}
