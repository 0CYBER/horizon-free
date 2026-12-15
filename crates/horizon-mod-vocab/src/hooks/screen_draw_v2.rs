//! The `screen_draw_v2` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Draw block `block`'s screen at `origin` (its top left, GUI pixels),
    /// over a plain panel with its slots' frames and under the items and
    /// labels, from the menu's data slots `data` (the block entity's `data`
    /// on the server): data slots are 16-bit on the wire as in vanilla (a
    /// bigger value wraps), and `data` is empty until the server's first
    /// values arrive, so read it with `get`. Version 2 also passes `pos`
    /// (`Option<[i32; 3]>`), the open menu's block position (`None` for a
    /// positionless menu), so existing both-sided level reads can inspect
    /// the client level at that position. Use this instead of `screen_draw`
    /// when the position is needed; both hooks run if registered. Draw with `native_sprite`, `native_fill` and
    /// `native_text`.
    #[hook(
        side = "client",
        contract = "listen",
        scope = "block_entity",
        key = "block",
        version = 2,
        neoforge = "none (see screen)"
    )]
    fn screen_draw_v2();
}
