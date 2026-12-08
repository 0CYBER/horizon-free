//! The `http_response` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A request the mod made with `http_get` is answered, at the start of a later server tick than the one it
    /// was made in, after `server_tick`'s start phase; a tick hands over a bounded batch. `ticket` is the value
    /// `http_get` returned, `token` the value it was given and `outcome` the response (any status, with its whole
    /// body) or why there is none. Only mod `owner`, the one that asked, hears it. Server-side.
    #[hook(
        side = "server",
        contract = "listen",
        owner = "owner",
        neoforge = "none (Paper plugins use their own HTTP client; neither NeoForge nor Paper has an event for it)",
        cancellable = false
    )]
    fn http_response();
}
