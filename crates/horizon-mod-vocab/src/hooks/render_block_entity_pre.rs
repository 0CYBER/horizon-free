//! The `render_block_entity_pre` hook. See `hooks/mod.rs` for the catalog format.

pub trait Hooks {
    /// Before the client submits a block entity's own renderer for this frame.
    /// Attach a `BlockEntityPart` to the desired blocks with
    /// `block_entity_part_on_block` (for example `minecraft:chest`).
    /// Only those blocks are asked. `block` names the block at `pos`, `state` is
    /// its block state and `entity` is its read-only handle when this level
    /// has a live record. A renderer can draw from the state alone.
    ///
    /// The draw starts at the lower north-west corner, in blocks, lit there.
    /// Geometry you add stays even if you return `Flow::Cancel`, which
    /// skips the stock drawing and `render_block_entity_post` at this position
    /// this frame. Each phase has a fresh pose and light. `draw.keep()` has
    /// no effect. This is the world pass, after culling, never a cache warmup,
    /// item preview or a nested draw.
    ///
    /// Only the block entity's renderer is affected. For example, canceling
    /// a sign hides its text. Its board, like a bed in 26.4.1, is terrain
    /// geometry (`block_render_visibility`). Mod-specific renderers continue
    /// to use `block_entity_submit`.
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        scope = "block_entity",
        key = "block",
        neoforge = "none (vanilla BlockEntityRenderDispatcher.submit)"
    )]
    fn render_block_entity_pre();
}
