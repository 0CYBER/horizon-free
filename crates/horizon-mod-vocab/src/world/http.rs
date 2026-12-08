//! `http_get`: a server mod's HTTP GET to a host the server's admin listed for it, answered later through the
//! `http_response` hook (`host/http.rs`).

/// A request a mod made: unique in the running world, never reused; the same value comes back in
/// `http_response`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
// exhaustive: an opaque id the game builds and mods only compare and hand back
#[derive(horizon_mod_api_macros::Wire)]
pub struct HttpTicket(pub u64);

/// Why `http_get` did not start a request. Nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum HttpRefusal {
    /// The caller is not inside a mod's hook, so no mod owns the answer.
    NotInMod,
    /// The calling mod's own manifest does not declare `[native] http`, or the game is not a server.
    NotPermitted,
    /// Not an absolute `http` or `https` URL with a host, or it carries a user name or password.
    InvalidUrl,
    /// The URL's host and port are not in the server admin's `[mod_http.<mod id>] hosts`.
    HostNotAllowed,
    /// The mod already has `MAX_PENDING_HTTP` requests waiting for their answer or still running, or the
    /// server has all its requests in flight.
    TooMany,
}

/// Why a request that started got no response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum HttpFailure {
    /// The time limit passed before the last body byte arrived.
    Timeout,
    /// The body is longer than the body limit; none of it is given.
    TooLarge,
    /// The host could not be resolved or reached, or the connection broke (TLS included); also a listed name
    /// that resolves to a local address the admin did not allow, with nothing sent.
    Connection,
}

/// What came back.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum HttpOutcome {
    /// A response with any status: `status` is the code (a 404 or a 500 is a response, not a failure) and `body`
    /// its whole body. Redirects are not followed: a 3xx comes back as it is.
    Response {
        /// The status code.
        status: u16,
        /// The whole body, at most the admin's `max_body_kib`.
        body: Vec<u8>,
    },
    /// No response.
    Failed(HttpFailure),
}

/// How many requests one mod may have waiting for their answer at once.
pub const MAX_PENDING_HTTP: usize = 8;
