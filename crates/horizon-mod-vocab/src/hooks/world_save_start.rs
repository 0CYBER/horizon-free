//! The `world_save_start` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The server is starting a whole-world save cycle (autosave, `/save-all`,
    /// pause, or server stop), after save admission succeeds and before any
    /// level, player, or level-data writing starts. `wait` says chunk writes
    /// will be flushed before returning.
    ///
    /// Fires once per whole-world save before every `level_save` and before
    /// `world_saved`; per-level saves do not fire it. On a server stop,
    /// connected players are saved before the final world save cycle begins.
    #[notes = r#"## World save start

- **`world_save_start(wait)`**: the server has admitted a whole-world save (autosave, `/save-all`, pause or stop), but has not started writing level, player or level data for this cycle. `wait` is true when chunk writes will be flushed before returning. Fires once before every `level_save` and before `world_saved`, never for a per-level save. On stop, connected players are saved before the final world save cycle begins."#]
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "none (NeoForge has no such event)"
    )]
    fn world_save_start();
}
