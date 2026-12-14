//! The `server_stopping` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0007

pub trait Hooks {
    /// The server begins teardown (NeoForge's `ServerStoppingEvent`), including
    /// after startup or the tick loop failed:
    /// the start of vanilla's `MinecraftServer.stopServer`, with the worlds
    /// still loaded and the players still connected and not yet saved, so a
    /// mod can save its own data or tell them. Each listener runs synchronously
    /// on the server thread before player disconnects and the final world save,
    /// so blocking here delays both; flush state that needs the world or
    /// connected players here (or begin stopping background workers), and leave
    /// joining mod-owned threads or flushing external state that needs no world
    /// access to `server_stopped`. Once `server_stopping` returns and the server
    /// finishes player cleanup, the final save attempt, network teardown, and
    /// storage release, world access is gone. `world_lifecycle`'s
    /// `WorldCloseFinal` follows once the worlds are saved. A server whose loop
    /// fails still fires this before the final save attempt and `server_stopped`.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "ServerStoppingEvent",
        fabric = "ServerLifecycleEvents.SERVER_STOPPING",
        cancellable = false
    )]
    fn server_stopping();
}
