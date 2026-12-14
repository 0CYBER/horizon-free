//! The `server_stopped` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0008

pub trait Hooks {
    /// Fired once at the end of server teardown, after `server_stopping` and
    /// the final save attempt and storage release. Each listener runs
    /// synchronously on the server thread, so joining mod-owned worker threads
    /// and flushing external or mod-side state here completes before the server
    /// thread exits (blocking delays teardown completion). By the time this hook
    /// fires, player cleanup, network teardown, and storage/session release have
    /// already finished—whether or not the final save succeeded—so world access
    /// is gone and listeners must not expect to read or write the world. Also
    /// fired when startup or teardown fails after startup began, including when
    /// a shutdown listener panics, on integrated and dedicated servers.
    /// Failed opens save only worlds already adopted by the server (the prepared
    /// level is installed; the session lock alone is not adoption). A failed
    /// save still reaches this hook, but does not emit `WorldCloseFinal`.
    #[hook(
        side = "server",
        contract = "listen",
        neoforge = "ServerStoppedEvent",
        cancellable = false
    )]
    fn server_stopped();
}
