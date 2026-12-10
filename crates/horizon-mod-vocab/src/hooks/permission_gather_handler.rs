//! The `permission_gather_handler` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Once per logical server start, after the operator levels load and before the server
    /// starts: name each permission handler this mod provides. A handler answers the permission
    /// node queries of the server it is selected for (`permission-handler` in server.properties).
    /// Push the handler's id, `<namespace>:<path>` style or any other text of 1 to 128 bytes;
    /// `default` is reserved for the built-in handler. An empty, over-long or reserved id, or two
    /// handlers with one id from any mods, is a registration error and the server answers no
    /// permission query. A mod that panics here leaves the server answering no permission query. Answers come from `permission_handler_query`. Side: server.
    #[hook(
        side = "server",
        contract = "collect",
        out = "handlers",
        answered_by = "mod",
        neoforge = "none (no NeoForge counterpart; permission nodes are a Horizon service)"
    )]
    fn permission_gather_handler();
}
