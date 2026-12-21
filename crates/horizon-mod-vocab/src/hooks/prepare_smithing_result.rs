//! The `prepare_smithing_result` hook (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server prepared a smithing result for `player` at `pos`. `inputs` holds
    /// the template, base and addition in that order. `result` starts with the
    /// recipe output or the answer to `prepare_smithing`. Each listener sees the
    /// previous answer and may replace it or clear it with None.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)",
        paper = "PrepareSmithingEvent"
    )]
    fn prepare_smithing_result();
}
