//! The `command_block_modification_limit` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Maximum block modification limit for `/fill`, `/clone`, and `/fillbiome`.
    /// The vanilla `MAX_BLOCK_MODIFICATIONS` game rule value is the default;
    /// `limit` starts unset and a replace listener can set the override.
    /// Server-side.
    ///
    /// Values returned below `1` are clamped to the minimum `1` (`.max(1)`).
    #[hook(
        side = "server",
        contract = "replace",
        out = "limit"
    )]
    fn command_block_modification_limit();
}
