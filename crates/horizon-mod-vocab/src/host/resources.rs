//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;

/// The host's methods both sides share of the `resources` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait ResourcesHost {
    /// Side: both.
    /// The winning bytes of resource `id` in `pack_type`'s stack, as
    /// `ResourceManager.getResource` answers it: the highest selected pack that
    /// supplies the file wins. Client resources are the selected asset packs over
    /// the game's assets; server data is the world's selected data packs over the
    /// game's and mods' data, with `minecraft:vanilla` kept unless disabled.
    /// `identifier` is the resource name without its `assets/<namespace>/` or
    /// `data/<namespace>/` prefix, e.g. `minecraft:models/block/stone.json` or
    /// `mymod:machines/furnace.json`. Missing, unreadable and files above
    /// [`MAX_RESOURCE_BYTES`](crate::MAX_RESOURCE_BYTES) return `None`; a client side (or one without that
    /// stack) also returns `None`. This read never reloads packs.
    #[access(PublishedResources)]
    fn resource(&self, pack_type: PackType, identifier: &Identifier) -> Option<Vec<u8>>;

    /// Side: both.
    /// Every selected pack's copy of `identifier` in `pack_type`'s stack,
    /// lowest priority pack first and the highest pack's copy last, as
    /// `ResourceManager.getResourceStack` answers it. Client resources are the
    /// selected asset packs over the game's assets; server data is the world's
    /// selected data packs over the game's and mods' data, with
    /// `minecraft:vanilla` kept unless disabled.
    /// `identifier` is the resource name without its `assets/<namespace>/` or
    /// `data/<namespace>/` prefix. A copy that cannot be read or is larger than
    /// [`MAX_RESOURCE_BYTES`](crate::MAX_RESOURCE_BYTES) is left out rather than
    /// failing the whole read; when that is the highest pack's copy, the stack
    /// ends with a lower pack's copy (whereas [`resource`](Self::resource)
    /// returns `None`). A side without that stack returns an empty list. This
    /// read never reloads packs.
    #[access(PublishedResources)]
    fn resource_stack(&self, pack_type: PackType, identifier: &Identifier) -> Vec<Vec<u8>>;

    /// Side: both.
    /// Every resource under `directory` in any namespace of `pack_type`'s stack
    /// whose path ends in `suffix`, listed once each in [`Identifier`] order
    /// (path first, then namespace), as `ResourceManager.listResources` answers
    /// it. `.mcmeta` metadata files and paths that are not valid identifiers
    /// are skipped. A `directory` that leaves its namespace or a side without
    /// that stack returns an empty list. This read never reloads packs.
    #[access(PublishedResources)]
    fn list_resources(&self, pack_type: PackType, directory: &str, suffix: &str)
    -> Vec<Identifier>;
}
