//! The `client_session_joined` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A join the mod asked for with `session_join` is over, at the start of a later client tick than the one it
    /// was made in. `ticket` is the value `session_join` returned, `token` the value it was given and `outcome`
    /// how it ended. Only mod `owner`, the one that asked, hears it. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        owner = "owner",
        neoforge = "none",
        cancellable = false
    )]
    fn client_session_joined();
}
