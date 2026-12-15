//! The `data_maps_updated` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The data maps of a registry were reloaded on the server or synced to the
    /// client (NeoForge's `DataMapsUpdatedEvent`): the place to build caches
    /// from the new values or post-process them. `registry` is the registry's id
    /// (`minecraft:item`, `minecraft:block`) and `cause` says how they arrived.
    /// A listener cannot cancel or change anything.
    ///
    /// `ServerReload`: the server merged the values of the types mods registered
    /// (`data_map_types`) from the world's data packs and mods' files.
    /// Fires once for each registry that has a type, right after
    /// `tags_updated`'s `ServerDataLoad` (tags are bound), on a world's first open
    /// and after every `/reload`. `ItemKey::data` and `BlockKey::data` read the
    /// new values.
    ///
    /// `ClientSync`: fired on a client after it installs data maps synced from
    /// the server during join (right after `tags_updated`) or after a server
    /// `/reload`, once for each registry in the previous or new snapshot in id
    /// order, including registries that lost their last synced map. Client reads
    /// (`ItemKey::data`, `data_map_value`, `data_map_entries`,
    /// `data_map_decoded_entries`) see the new values.
    ///
    /// Runs in Reloading: published asset/data queries can rebind caches,
    /// including on first open; world handles and transactions remain
    /// unavailable.
    #[hook(side = "both", contract = "listen", neoforge = "DataMapsUpdatedEvent")]
    fn data_maps_updated();
}
