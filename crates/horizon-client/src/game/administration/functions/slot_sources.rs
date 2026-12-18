//! Validate the slot-source candidate graph before replacing the loaded snapshot.
use super::{DataStore, Game};
use horizon_client::command::args::Registries;
impl Game<'_> {
    /// The tag ids a store's packs define for `kind` (`tags/<ns>:<kind>/<path>` files).
    fn pack_tag_ids(store: &DataStore, kind: &str) -> std::collections::BTreeSet<String> {
        let prefix = format!("{kind}/");
        store
            .files
            .keys()
            .filter_map(|key| {
                let (ns, path) = key.strip_prefix("tags/")?.split_once(':')?;
                let path = path.strip_prefix(prefix.as_str())?;
                Some(horizon_client::command::args::normalize(&format!(
                    "{ns}:{path}"
                )))
            })
            .collect()
    }
    /// The item tags a candidate load would have: the live ones, less those only the loaded
    /// packs define, plus the candidate packs' own. The world tables that publish them are
    /// staged after this check, so a filter may name a tag its own pack adds.
    fn candidate_item_tags(&self, store: &DataStore) -> Vec<String> {
        let pack_tags = |store: &DataStore| Self::pack_tag_ids(store, "item");
        let base: std::collections::BTreeSet<String> = self
            .res
            .items()
            .item_tags
            .keys()
            .map(|id| horizon_client::command::args::normalize(id))
            .collect();
        let loaded = pack_tags(&self.fns.store);
        let candidate = pack_tags(store);
        let mut tags: std::collections::BTreeSet<String> = self
            .ui
            .registries
            .tags("minecraft:item")
            .iter()
            .filter(|id| base.contains(*id) || !loaded.contains(*id))
            .cloned()
            .collect();
        tags.extend(candidate);
        tags.into_iter().collect()
    }
    /// The loot-table tags a candidate load would have: the live ones plus the candidate
    /// packs' own. On a world's first open the live ones come from the default, pack-less
    /// loot snapshot `build_registries` synced before `load_server_loot` runs in
    /// `finish_open_world`, after admission; the packs' tags are already in the candidate
    /// store's files, so an inline `#tag` loot entry names one its own pack defines.
    fn candidate_loot_table_tags(&self, store: &DataStore) -> Vec<String> {
        let mut tags: std::collections::BTreeSet<String> = self
            .ui
            .registries
            .tags("minecraft:loot_table")
            .iter()
            .map(|id| horizon_client::command::args::normalize(id))
            .collect();
        tags.extend(Self::pack_tag_ids(store, "loot_table"));
        tags.into_iter().collect()
    }
    /// The registries a candidate load is checked and compiled against: its slot sources and
    /// tags, its item tags and its loot-table tags, which the world tables publish only later.
    pub(in crate::game) fn candidate_slot_source_registries(
        &self,
        store: &DataStore,
    ) -> Registries {
        let item_tags = self.candidate_item_tags(store);
        let mut registries = self.ui.registries.clone();
        // `Registries::tags` reads an exported registry's entry first (sync_pack_tag_ids).
        if let Some(entry) = registries.by_registry.get_mut("minecraft:item") {
            entry.tags.clone_from(&item_tags);
        }
        registries.item_tags = item_tags;
        // `Registries::tags` has no `loot_tables`-style field to fall back to, so the
        // entry must carry the candidate tags (and the ids it would otherwise hide).
        let loot_table_tags = self.candidate_loot_table_tags(store);
        let loot_table_ids = registries.loot_tables.clone();
        let entry = registries
            .by_registry
            .entry("minecraft:loot_table".into())
            .or_default();
        if entry.ids.is_empty() {
            entry.ids = loot_table_ids;
        }
        entry.tags = loot_table_tags;
        let entry = registries
            .by_registry
            .entry("minecraft:slot_source".into())
            .or_default();
        entry.ids = store.slot_sources.keys().cloned().collect();
        entry.tags = store
            .slot_source_tags
            .keys()
            .filter(|id| store.slot_source_tag(id).is_ok())
            .cloned()
            .collect();
        registries
    }
}
