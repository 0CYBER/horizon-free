//! The `sculk_pulse_length` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Override the length of a sculk pulse in ticks.
    /// `kind` is one of `"sensor_active"` (a sculk sensor's active phase),
    /// `"catalyst_bloom"` (a catalyst's bloom pulse) or `"shrieker"` (a
    /// shrieker's shrieking phase). `default_ticks` is the vanilla duration.
    /// `ticks` starts as `None`; a listener can fix the replacement. The engine
    /// uses `ticks.unwrap_or(default_ticks)`, so an unmodified game keeps vanilla
    /// behaviour. Values are clamped to 1..=200. Server-side.
    #[hook(
        side = "server",
        contract = "replace",
        out = "ticks"
    )]
    fn sculk_pulse_length();
}
