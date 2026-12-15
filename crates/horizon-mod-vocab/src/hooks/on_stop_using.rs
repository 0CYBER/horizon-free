//! The `on_stop_using` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `IItemExtension.onStopUsing`: `entity` (`None` for a
    /// player) stopped using `stack` in `hand` with `time_left` ticks
    /// remaining (`0` when the use finished naturally). Fires once per
    /// stop on both sides after the use state is cleared (and after
    /// `release_using`, `living_entity_use_item_finish`, and the finish
    /// vibration), whether the use ended by releasing the button,
    /// switching slots or items, swapping hands, or finishing. Change the
    /// world only where this `Game` runs the world, not on a server's
    /// client.
    #[hook(
        side = "both",
        contract = "listen",
        scope = "item",
        key = "stack",
        neoforge = "IItemExtension.onStopUsing"
    )]
    fn on_stop_using();
}
