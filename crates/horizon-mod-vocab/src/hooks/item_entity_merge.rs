//! The `item_entity_merge` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: append

pub trait Hooks {
    /// The dropped item `into` (holding `into_stack`) is about to take some or all of the
    /// dropped item `from` (holding `from_stack`) into its stack (`ItemEntity.tryToMerge`).
    /// Vanilla has already found the two mergeable: close enough, the same item and
    /// components, the same pickup owner, and both counts fitting one stack. Set `canceled`
    /// to keep them apart: neither changes. They are asked about again each time either
    /// looks for neighbours (every 2 ticks while moving between blocks, else every 40).
    /// Merges vanilla refuses are not asked about. The level's dropped items are held while
    /// they merge, so go by the stacks given here, not by looking `into` or `from` up.
    /// Server-side.
    #[notes = r#"## Dropped item merge

`item_entity_merge(dimension, into, into_stack, from, from_stack, canceled)` is asked just before one dropped item takes another into its stack; set `canceled` to keep both as they are. Use it for drops that belong to different players or items that never merge. It is not asked about pairs vanilla would not merge. With no listener nothing changes."#]
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "none (Java mods mix into ItemEntity.tryToMerge)"
    )]
    fn item_entity_merge();
}
