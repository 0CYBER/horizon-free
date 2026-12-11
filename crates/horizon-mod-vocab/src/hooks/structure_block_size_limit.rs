//! The `structure_block_size_limit` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Maximum `offset`/`size` limit for `SetStructureBlock` packet operations.
    /// The returned `limit` bounds only the `offset` and `size` fields of the
    /// `SetStructureBlock` packet; the vanilla limit (48) is the default,
    /// `limit` starts unset and a replace listener can set the override.
    /// Server-side.
    ///
    /// Values returned below `1` are clamped to the minimum `1` (`.max(1)`).
    /// Because `SetStructureBlock` reads `offset` as `i8`, the effective
    /// maximum is `127` (`i8::MAX`).
    ///
    /// Corner-based (`ScanArea`) structure size detection is NOT bounded by this
    /// hook.
    #[hook(
        side = "server",
        contract = "replace",
        out = "limit"
    )]
    fn structure_block_size_limit();
}
