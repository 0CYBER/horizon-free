//! The `register_client_commands` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0017

pub trait Hooks {
    /// The client's own commands (NeoForge's `RegisterClientCommandsEvent`), which
    /// `command` runs: push a `Command` per usage (`x <mode:word>`).
    /// Asked when a connection starts and again when the server sends its
    /// own tree, so the chat box colours, completes and lists them as the
    /// game's own; a name the game already has keeps that command's
    /// behaviour. Each usage's `level` is checked against the local player's
    /// permission level: below it, the usage is neither completed nor run.
    #[hook(
        side = "client",
        contract = "collect",
        out = "commands",
        version = 2,
        neoforge = "RegisterClientCommandsEvent"
    )]
    fn register_client_commands();
}
