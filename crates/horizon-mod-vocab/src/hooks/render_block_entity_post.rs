//! The `render_block_entity_post` hook. See `hooks/mod.rs` for the catalog format.

pub trait Hooks {
    /// After the client submits the block entity's renderer at `pos`, if
    /// `render_block_entity_pre` did not cancel it. Attach a `BlockEntityPart`
    /// to each block of interest with `block_entity_part_on_block`.
    /// The block name, state and optional handle match the pre hook.
    /// `draw` starts afresh at the lower north-west corner with the block's light.
    /// Add geometry for this frame only, such as a label on a chest.
    #[hook(
        side = "client",
        contract = "listen",
        scope = "block_entity",
        key = "block",
        neoforge = "none (vanilla BlockEntityRenderDispatcher.submit)"
    )]
    fn render_block_entity_post();
}
