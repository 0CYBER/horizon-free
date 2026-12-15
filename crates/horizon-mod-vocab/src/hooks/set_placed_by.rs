//! The `set_placed_by` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// `Block.setPlacedBy`: this block has been placed at `pos` with `state`, its
    /// block entity and vanilla `setPlacedBy` work (such as companion blocks) exist,
    /// and any block-item `ItemPart::on_block_placed_by` notice has not run yet.
    /// `placer` is the placing entity when known, or `None` for a dispenser,
    /// `PlayerRef::place_block`, or `LevelRef::set_placed_by`. `stack` is the
    /// optional read-only stack the block was placed from. Writes through the
    /// `ServerHost` join the active transaction, if any. Only Parts attached to the
    /// placed block hear this server notice.
    #[notes = r##"## After a block is placed (`Block.setPlacedBy`)

`BlockPart::set_placed_by` is the server-side `Block.setPlacedBy` callback (hook version 1)
for the block standing at `pos`. It runs after the block write, block-entity creation,
stack block-entity data application and vanilla `Block.setPlacedBy` work have completed,
and before `ItemPart::on_block_placed_by` on block-item placements. The event carries
`level`, `pos`, final `state`, optional `placer` (`EntityRef`) and optional read-only
`stack`. Direct code placements via `LevelRef::set_placed_by` or `PlayerRef::place_block`
also notify the placed block's part with `placer: None` and without notifying any item part.
Writes made through the `ServerHost` join the caller's active transaction, if any.
Blocks without a subscribed Part cost one `block_listens` lookup with no event construction
or stack conversion.
"##]
    #[hook(
        side = "server",
        contract = "listen",
        scope = "block",
        key = "state",
        neoforge = "none (vanilla Block.setPlacedBy)"
    )]
    fn set_placed_by(
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        placer: Option<EntityRef>,
        stack: Option<&ItemStack>,
    );
}
