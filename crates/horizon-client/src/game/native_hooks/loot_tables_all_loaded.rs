use super::*;

impl Game<'_> {
    /// Every loot table of a server data load has loaded and the full set is
    /// readable (Fabric's `LootTableEvents.ALL_LOADED`), after the last
    /// per-table `loot_table_load` and after `tags_updated` for the load.
    pub(in crate::game) fn native_loot_tables_all_loaded(
        &mut self,
        reload: bool,
        table_count: usize,
    ) {
        let phase = self.mod_phase.clone();
        let _reload = phase
            .reloading()
            .expect("loot all-loaded notice on its owning thread");
        self.fire_loot_tables_all_loaded(reload, table_count);
    }
}
