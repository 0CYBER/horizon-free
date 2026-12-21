//! The `block_entity_collect_components` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

// After the existing unnumbered declarations, so their notes and wire records stay as they were.
// catalog-order: append

pub trait Hooks {
    /// The data components the mod block entity `entity` at `pos` in `level` puts on
    /// the item it becomes (`BlockEntity.collectImplicitComponents`): set `components`
    /// to a compound of component id to value. Asked on the server when a loot table
    /// copies components from the block entity (`copy_components` with `source` of
    /// `block_entity`, as a block broken by a player or an explosion rolls), and when a
    /// creative player picks the block with Ctrl. The values join the components the entity
    /// collects (`BlockEntity.collectComponents`), over any it stores: what `copy_components`
    /// and a block predicate's `components` read. The saved data that `copy_custom_data` and
    /// `copy_name` read is unchanged. Leave it unset to add none. Read from `pos`, `level` and `entity`
    /// alone; the block entity is not changed. Its counterpart in the other direction is
    /// `ItemPart::on_block_placed_by`.
    #[notes = r##"## Components a block entity puts on its item

`BlockEntityPart::block_entity_collect_components` is the server-side
`BlockEntity.collectImplicitComponents` (hook version 1). It runs for a mod block entity
whose type your Part owns, when its block's loot table copies components from the block
entity (`minecraft:copy_components` with `source: block_entity`, rolled for a block a player
breaks or an explosion destroys) and when a creative player Ctrl + picks the block. Return a
compound of component id to value, such as `mymod:energy`; it joins the components the entity
collects (`BlockEntity.collectComponents`) over the ones it stores, as vanilla's implicit
components do: `copy_components`, filtered by its `include` and `exclude` lists, and a block
predicate's `components` read it, while `copy_custom_data` and `copy_name` read the saved data
as before. Returning `None` adds nothing, and an entity whose type has no subscribed Part costs one
`has_part_hook` check. A block destroyed without a loot roll that names the block entity
(`/setblock ... destroy`, a piston, `/loot ... mine`) does not ask yet.
"##]
    #[hook(
        side = "server",
        contract = "replace",
        out = "components",
        scope = "block_entity",
        key = "entity",
        neoforge = "BlockEntity.collectImplicitComponents"
    )]
    fn block_entity_collect_components();
}
