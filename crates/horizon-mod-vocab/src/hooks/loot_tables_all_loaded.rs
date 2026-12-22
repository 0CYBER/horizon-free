//! The `loot_tables_all_loaded` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Every loot table of a server data load has loaded and the full set
    /// is readable (Fabric's `LootTableEvents.ALL_LOADED`): the moment to
    /// rebuild an index over the tables, once per load instead of once per
    /// table. It fires after the last `loot_table_load` of the load, so
    /// tables carry every mod's per-table edits, and after `tags_updated`
    /// for the same load, so tag references in the tables resolve. `reload`
    /// is false on a world's first open and true after `/reload`, as
    /// `tags_updated`'s `ServerDataLoad` cause carries it; `table_count`
    /// is how many tables the load published. Notice only: reading tables
    /// stays through the existing surface, and changing them stays on
    /// `loot_table_load`. Server-side; the client never loads loot tables,
    /// so it never fires there. A load that fails to publish tables does
    /// not fire it. Runs in Reloading: published asset/data queries can
    /// rebuild caches; world handles and transactions remain unavailable.
    #[hook(
        side = "server",
        contract = "listen",
        fabric = "LootTableEvents.ALL_LOADED",
        cancellable = false
    )]
    fn loot_tables_all_loaded();
}
