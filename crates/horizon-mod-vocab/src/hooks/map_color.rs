//! The `map_color` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The map colour (`MapColor.id`, `0..=61`, where `0` is `MapColor.NONE`) the block `state`
    /// shows at `pos` in `dimension` (`IBlockExtension.getMapColor` /
    /// `BlockState.getMapColor(level, pos)`), asked on an authoritative server during
    /// `MapItem.update` with the level read-only. `color` starts at the state's own
    /// `StateFacts.map_color`; mutate it to supply a custom `MapColor` id. Returning `0`
    /// (`MapColor.NONE`) during the downward column scan causes the map update to keep scanning
    /// downward, as vanilla does. Asked at each place vanilla `MapItem.update` calls
    /// `BlockState.getMapColor`: the dirt and stone default states at `[0, 0, 0]` under a
    /// ceiling, each step of the downward scan from the surface, the final scanned block (or its
    /// fluid's legacy block when the fluid is not sturdy on top), and bedrock at `[x, 0, z]` for
    /// an empty column. Answers above 61 are refused with a one-time warning per block and fall
    /// back to the state's own colour. With no part attached to the state, the cost is one
    /// subscription lookup. Keep the answer a pure function of the level, `pos` and `state`.
    /// Diverges from upstream: new hook.
    #[notes = r#"## Block map colour

- **`BlockPart::map_color(host, event)`** (`MapColorEvent { dimension, pos, state, color }`): set `event.color` to supply a block's `MapColor` id (`0..=61`) at `event.pos` during `MapItem.update` (NeoForge's `IBlockExtension.getMapColor`). `event.color` starts with the state's own `MapColor` id (`0` is `MapColor.NONE`, which lets the downward column scan continue past the block). Asked on authoritative servers with a read-only host at the same places vanilla calls `BlockState.getMapColor`: ceiling noise (dirt and stone default states at `[0, 0, 0]`), the downward column scan, the final block or non-sturdy fluid's legacy block, and bedrock at `[x, 0, z]` for an empty column. Answers above 61 are refused (logged once per block) and fall back to the state's own colour. With no part attached to the state, one subscription lookup. Diverges from upstream: new hook."#]
    #[hook(
        side = "server",
        contract = "collect",
        out = "color",
        scope = "block",
        key = "state",
        host = "read",
        neoforge = "IBlockExtension.getMapColor, IBlockStateExtension.getMapColor"
    )]
    fn map_color();
}
