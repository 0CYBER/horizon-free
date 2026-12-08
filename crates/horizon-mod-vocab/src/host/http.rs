//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The server host's methods of the `http` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait HttpServerHost {
    /// Side: server.
    /// Starts an HTTP GET of `url` and returns at once: the answer comes later, to this mod only, through
    /// `Hooks::http_response` with the returned ticket and `token`, on the server thread at the start of a
    /// later tick. The tick never waits for the network. Redirects are not followed, and no header but the
    /// engine's own is sent.
    ///
    /// Nothing is allowed by default. The call needs both `[native] http = true` in the native package the game
    /// loaded for the calling mod (another mod's declaration does not count; native mods only), and the server
    /// admin's `[mod_http.<mod id>] hosts` or `local_hosts` in `server.toml` naming the URL's host and port. A name
    /// in `hosts` reaches public addresses only; a local service needs its literal address in `hosts`, or its name in
    /// `local_hosts`, and is otherwise a `Connection` failure with nothing sent. The admin's `max_body_kib` (default
    /// 1024, at most 8192) bounds the body. `timeout_seconds` (default 10, at most 30) is one deadline for the whole
    /// request, resolving, connecting, TLS and the body: the request is over by then, as a `Timeout` failure at
    /// worst. The deadline is the request's, not the hook's: the answer is handed over at a later tick, so
    /// `http_response` can run after it, while the server is paused or when the answer waits for a later tick.
    ///
    /// Refused with `NotInMod` outside a mod's hook, `NotPermitted` without the package's declaration (also on a
    /// client and for an unidentified caller), `InvalidUrl` for anything but an absolute `http` or `https` URL
    /// without a user name or password, `HostNotAllowed` for a host or port the admin did not list, and `TooMany`
    /// with `MAX_PENDING_HTTP` requests of the mod still waiting or the server's requests all in flight. Only a
    /// request that was started is answered, never in the tick it was made; the answer is dropped with the world.
    #[access(WorldOnly)]
    fn http_get(&mut self, url: &str, token: u64) -> Result<HttpTicket, HttpRefusal>;
}
