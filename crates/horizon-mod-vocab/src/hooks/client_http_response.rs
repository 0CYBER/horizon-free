//! The `client_http_response` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// A request the mod made with `http_get` on a client is answered, at the start of a later client tick than
    /// the one it was made in; a tick hands over a bounded batch. `ticket` is the value `http_get` returned,
    /// `token` the value it was given and `outcome` the response (any status, with its whole body) or why there is
    /// none. Only mod `owner`, the one that asked, hears it. Client-side. Requests reach public addresses only,
    /// and redirects are not followed.
    #[hook(
        side = "client",
        contract = "listen",
        owner = "owner",
        neoforge = "none",
        cancellable = false
    )]
    fn client_http_response();
}
