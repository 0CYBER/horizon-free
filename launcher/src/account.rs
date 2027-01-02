//! Microsoft account sign-in (docs/microsoft-account.md): the OAuth device-code flow, then Xbox
//! Live, XSTS and the Minecraft services, the game ownership check and the profile. Secrets (the
//! Microsoft refresh token, the Minecraft access token, the last ownership answer) live in the OS
//! keychain or a private file (macOS and systems without a keychain); accounts.json keeps only
//! names and UUIDs. The game gets the session in a file it
//! reads once (`--session-file`), never on its command line. Tokens never reach logs, errors or
//! output.
//!
//! The owner gate ([`launch`]): the launcher starts the game only while an account in it owns
//! Minecraft: Java Edition, as other launchers do. Offline names play behind such an account.
//! The game binary itself, its harnesses and the servers don't go through the launcher's gate.
//!
//! The Azure app (client ID) is Horizon's own and is configuration: `HORIZON_MSA_CLIENT_ID` at
//! build time, or at run time to override it. Without one, sign-in says it is not configured.
pub mod session;
mod storage;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The service name for credentials in the system keychain.
pub const SERVICE: &str = "dev.playhorizon.launcher";
const SCOPE: &str = "XboxLive.signin offline_access";
pub const NOT_CONFIGURED: &str = "This build of the launcher has no Microsoft sign-in (HORIZON_MSA_CLIENT_ID), so it can't start the game.";
/// What every Play says while no account in the launcher owns the game.
pub const NEEDS_OWNER: &str =
    "Sign in with a Microsoft account that owns Minecraft: Java Edition to play";
const DOES_NOT_OWN: &str = "This account doesn't own Minecraft: Java Edition.";
const OTHER_PROFILE: &str =
    "The Microsoft account now has another Minecraft profile. Sign in again.";
const SIGN_IN_AGAIN: &str = "Your Microsoft sign-in expired. Sign in again.";
/// The Minecraft token is renewed when it has less than this left: the game uses it for the
/// whole session, so Play renews one with less.
const RENEW_BEFORE: u64 = 3600;
/// The launcher renews a token in the background once it has less than this left, so that
/// Play seldom has to (`session::renew_ahead`).
pub const RENEW_AHEAD: u64 = 6 * 3600;
/// How long the services' "owns the game" answer lets Play start without asking them again.
/// The launcher asks again in the background once the game runs; a "no" then blocks the next
/// Play, never the running game.
const OWNERSHIP_TRUSTED: u64 = 24 * 3600;

/// The configured Azure app, if any: the run-time variable wins over the build-time one, and an
/// empty value means none.
pub fn client_id() -> Option<String> {
    std::env::var("HORIZON_MSA_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("HORIZON_MSA_CLIENT_ID").map(str::to_owned))
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
}

/// Where the requests go: the real services, or a mock in tests.
#[derive(Clone, Debug)]
pub struct Endpoints {
    /// The OAuth 2.0 v2 endpoints for personal accounts (`…/devicecode`, `…/token`).
    pub microsoft: String,
    pub xbox_user: String,
    pub xsts: String,
    /// api.minecraftservices.com.
    pub minecraft: String,
}

impl Endpoints {
    pub fn live() -> Self {
        // Development builds only: `HORIZON_MSA_MICROSOFT_ENDPOINT` points the device-code and
        // token requests at a local mock, to see and screenshot the sign-in panel.
        let microsoft = std::env::var("HORIZON_MSA_MICROSOFT_ENDPOINT")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .unwrap_or_else(|| "https://login.microsoftonline.com/consumers/oauth2/v2.0".into());
        Self {
            microsoft,
            xbox_user: "https://user.auth.xboxlive.com/user/authenticate".into(),
            xsts: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
            minecraft: "https://api.minecraftservices.com".into(),
        }
    }
}

/// Orders resolved addresses so the two families alternate, the first one's address first (the
/// order RFC 8305 asks a client to try them in). A host whose IPv6 route is dead then costs one
/// short attempt before its IPv4 address is tried, instead of every AAAA record in turn.
fn interleave(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first) = addrs.first().map(SocketAddr::is_ipv6) else {
        return addrs;
    };
    let (mut same, mut other): (Vec<_>, Vec<_>) =
        addrs.into_iter().partition(|a| a.is_ipv6() == first);
    same.reverse();
    other.reverse();
    let mut out = Vec::with_capacity(same.len() + other.len());
    while !same.is_empty() || !other.is_empty() {
        out.extend(same.pop());
        out.extend(other.pop());
    }
    out
}

/// The system's resolver with its answer interleaved (`interleave`).
struct Interleaved<R>(R);

impl<R: ureq::Resolver> ureq::Resolver for Interleaved<R> {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        self.0.resolve(netloc).map(interleave)
    }
}

struct System;

impl ureq::Resolver for System {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        netloc.to_socket_addrs().map(Iterator::collect)
    }
}

/// The agent builder sign-in requests start from: the launcher's user agent, a 20 s timeout, a
/// 10 s connect timeout (shared between the addresses, so a dead IPv6 route falls back to IPv4
/// long before the 20 s run out) and addresses of both families interleaved.
fn builder() -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .timeout_connect(Duration::from_secs(10))
        .resolver(Interleaved(System))
        .user_agent(&format!("horizon-launcher/{}", crate::backend::VERSION))
}

/// A sign-in request and what its agent was built with: whether it goes through the player's
/// proxy, and the last lookup its resolver made. A failure is diagnosed from those, so from the
/// addresses the request tried, with no second lookup.
struct Request {
    inner: ureq::Request,
    proxied: bool,
    resolved: Resolved,
}

/// A request's last lookup: the host name it was for and the addresses it returned. None after a
/// lookup failed, so a redirect's failed lookup leaves nothing of the one before it.
type Resolved = std::sync::Arc<Mutex<Option<(String, Vec<std::net::IpAddr>)>>>;

impl Request {
    fn set(self, header: &str, value: &str) -> Self {
        Self {
            inner: self.inner.set(header, value),
            ..self
        }
    }
}

/// A resolver that keeps its last lookup.
struct Recording<R>(R, Resolved);

impl<R: ureq::Resolver> ureq::Resolver for Recording<R> {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        let result = self.0.resolve(netloc);
        // `netloc` is `host:port`, as ureq asks for it.
        let host = netloc.rsplit_once(':').map_or(netloc, |(host, _)| host);
        *self.1.lock().unwrap_or_else(|e| e.into_inner()) = result
            .as_ref()
            .ok()
            .map(|addrs| (host.to_owned(), addrs.iter().map(SocketAddr::ip).collect()));
        result
    }
}

/// A request to `url`: the launcher's user agent, a 20 s timeout, and the player's proxy when one
/// is set (`proxy`), since a sign-in has to get out the way downloads do.
fn request_to(method: &str, url: &str) -> Request {
    request_through(Interleaved(System), crate::proxy::for_url(url), method, url)
}

/// `request_to` with its resolver and proxy given. The proxy is decided here, once: a setting
/// changed later doesn't change what this request's failure means.
fn request_through(
    resolver: impl ureq::Resolver + 'static,
    proxy: Option<ureq::Proxy>,
    method: &str,
    url: &str,
) -> Request {
    let resolved = Resolved::default();
    let proxied = proxy.is_some();
    let mut agent = builder().resolver(Recording(resolver, resolved.clone()));
    if let Some(proxy) = proxy {
        agent = agent.proxy(proxy);
    }
    agent = crate::proxy::tls_config(agent);
    Request {
        inner: agent.build().request(method, url),
        proxied,
        resolved,
    }
}

/// One request's result: the status and the JSON body (empty when there is none). Transport
/// errors name the service, never the URL's query or the request.
fn send(request: Request, body: Option<Body>, service: &str) -> Result<(u16, Value), String> {
    send_logging_to(&mut log(), request, body, service)
}

/// The launcher's log: stderr, written fallibly (`eprintln!` panics when stderr is closed). Tests
/// get a sink: libtest captures `eprint!`, not writes to `io::stderr()`, which would split its
/// own lines.
fn log() -> impl std::io::Write {
    #[cfg(test)]
    return std::io::sink();
    #[cfg(not(test))]
    return std::io::stderr();
}

/// One line in the launcher's log; a failed write is ignored.
fn log_line(line: std::fmt::Arguments) {
    use std::io::Write as _;
    let _ = writeln!(log(), "{line}");
}

/// `send`, with the transport error's log line going to `log`. A failed write is ignored: the
/// player still needs the card.
fn send_logging_to(
    log: &mut dyn std::io::Write,
    request: Request,
    body: Option<Body>,
    service: &str,
) -> Result<(u16, Value), String> {
    let Request {
        inner: request,
        proxied,
        resolved,
    } = request;
    // The service's own host, for the card; the URL itself is never shown or logged.
    let host = request.request_url().ok().map(|u| u.host().to_owned());
    let result = match body {
        None => request.call(),
        Some(Body::Form(fields)) => request.send_form(&fields),
        Some(Body::Json(value)) => request.set("Accept", "application/json").send_json(value),
    };
    let response = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(e)) => {
            let (mut shown, mut logged) = transport_failure(service, &e);
            let resolved = resolved.lock().unwrap_or_else(|e| e.into_inner()).take();
            // Through a proxy, the addresses are the proxy's and the hosts file isn't consulted;
            // after a redirect, the last lookup was for another host.
            let here = |h: &String| {
                resolved
                    .as_ref()
                    .is_some_and(|(looked_up, addrs)| looked_up == h && points_here(addrs))
            };
            if let Some(host) = host.filter(|h| !proxied && maybe_hosts_file(&e, h) && here(h)) {
                shown = hosts_file_card(service, &host);
                logged += "; loopback";
            }
            let _ = writeln!(log, "Horizon: {logged}");
            return Err(shown);
        }
    };
    let status = response.status();
    let text = response.into_string().unwrap_or_default();
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

/// Whether a failure to reach `host` may come from the hosts file sending it to this computer: a
/// DNS or connect failure for a host name (an address doesn't go through the hosts file).
/// Blockers of telemetry often add such lines for Xbox Live hosts.
fn maybe_hosts_file(e: &ureq::Transport, host: &str) -> bool {
    matches!(
        e.kind(),
        ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed
    ) && host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_err()
}

/// Whether every address is this computer (`127.0.0.0/8`, `::1`) or none (`0.0.0.0`, `::`), the
/// IPv4 ones in their IPv6-mapped form (`::ffff:127.0.0.1`) too.
fn points_here(addrs: &[std::net::IpAddr]) -> bool {
    !addrs.is_empty()
        && addrs
            .iter()
            .map(|a| a.to_canonical())
            .all(|a| a.is_loopback() || a.is_unspecified())
}

/// The card for a service host that resolved to this computer: what was seen and where to look.
/// A VPN or a DNS blocker can answer so too, so nothing tells the player to remove lines.
fn hosts_file_card(service: &str, host: &str) -> String {
    let file = if cfg!(windows) {
        r"C:\Windows\System32\drivers\etc\hosts"
    } else {
        "/etc/hosts"
    };
    format!(
        "Could not reach {service}: {host} resolves to this computer. Check the hosts file \
         ({file}) and any DNS blocker or VPN."
    )
}

/// A request that got no answer: what the card says (the kind of failure in a few words) and what
/// the log says. The log has fixed names only, never a dependency's text: ureq's messages and the
/// causes' `Display` can quote header bytes, a proxy setting's query or a certificate's URI names,
/// and `Transport`'s own `Display` starts with the URL.
fn transport_failure(service: &str, e: &ureq::Transport) -> (String, String) {
    let causes = causes(e);
    let shown = match reason(e.kind(), e.message(), &causes) {
        Some(why) => format!("Could not reach {service}: {why}. Check your internet connection."),
        None => format!("Could not reach {service}. Check your internet connection."),
    };
    let mut logged = format!("could not reach {service}: {:?}", e.kind());
    for cause in causes {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            logged += &format!("; io={:?}", io.kind());
            if let Some(code) = io.raw_os_error() {
                logged += &format!(" os={code}");
            }
        } else if let Some(tls) = cause.downcast_ref::<ureq::rustls::Error>() {
            logged += &format!("; tls={}", tls_name(tls));
        } else if let Some(inner) = cause.downcast_ref::<ureq::Error>() {
            logged += &format!("; ureq={:?}", inner.kind());
        }
        // Anything else is left out: an io::Error made from a message wraps that text.
    }
    (shown, logged)
}

/// A fixed name for a TLS error: rustls's `Display` can include the certificate's names.
fn tls_name(e: &ureq::rustls::Error) -> &'static str {
    use ureq::rustls::{CertificateError as Cert, Error as Tls};
    match e {
        Tls::InvalidCertificate(cert) => match cert {
            Cert::UnknownIssuer => "UnknownIssuer",
            Cert::Expired | Cert::ExpiredContext { .. } => "Expired",
            Cert::NotValidYet | Cert::NotValidYetContext { .. } => "NotValidYet",
            Cert::NotValidForName | Cert::NotValidForNameContext { .. } => "NotValidForName",
            Cert::Revoked => "Revoked",
            Cert::BadSignature => "BadSignature",
            _ => "InvalidCertificate",
        },
        Tls::InvalidMessage(_) => "InvalidMessage",
        Tls::AlertReceived(_) => "AlertReceived",
        Tls::PeerIncompatible(_) => "PeerIncompatible",
        Tls::PeerMisbehaved(_) => "PeerMisbehaved",
        Tls::DecryptError => "DecryptError",
        _ => "other",
    }
}

/// The error's causes, outermost first. `io::Error::source` skips the error it wraps (rustls's
/// handshake errors come wrapped), so this steps into it.
fn causes(e: &ureq::Transport) -> Vec<&(dyn std::error::Error + 'static)> {
    let mut out = Vec::new();
    let mut next = std::error::Error::source(e);
    while let Some(cause) = next {
        out.push(cause);
        next = match cause.downcast_ref::<std::io::Error>() {
            Some(io) => io.get_ref().map(|inner| inner as _),
            None => cause.source(),
        };
    }
    out
}

/// Why a request got no answer, for the player; None keeps the plain sentence.
fn reason(
    kind: ureq::ErrorKind,
    message: Option<&str>,
    causes: &[&(dyn std::error::Error + 'static)],
) -> Option<&'static str> {
    use std::io::ErrorKind as Io;
    use ureq::rustls::{CertificateError as Cert, Error as Tls};
    use ureq::ErrorKind as K;
    let tls = causes.iter().find_map(|c| c.downcast_ref::<Tls>());
    let io = causes
        .iter()
        .find_map(|c| c.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    // ureq's message for a failed handshake: the TCP connection was made.
    let handshake = message == Some("tls connection init failed");
    Some(match (kind, tls, io) {
        (_, Some(Tls::InvalidCertificate(Cert::UnknownIssuer)), _) => {
            "the secure connection was refused (certificate not trusted)"
        }
        (
            _,
            Some(Tls::InvalidCertificate(
                Cert::Expired
                | Cert::ExpiredContext { .. }
                | Cert::NotValidYet
                | Cert::NotValidYetContext { .. },
            )),
            _,
        ) => "the secure connection was refused (certificate out of date; check your clock)",
        (_, Some(_), _) => "the secure connection failed",
        (K::Dns, _, _) => "the server's address could not be found (DNS)",
        (K::ProxyConnect, _, _) => "the proxy could not connect",
        (K::ProxyUnauthorized, _, _) => {
            "the proxy requires authentication or rejected its credentials"
        }
        (K::InvalidProxyUrl, _, _) => "the proxy setting is not valid",
        (K::ConnectionFailed | K::Io, _, Some(Io::TimedOut | Io::WouldBlock)) => {
            "the connection timed out"
        }
        (K::ConnectionFailed, _, _) if handshake => "the secure connection was cut off",
        (K::ConnectionFailed | K::Io, _, Some(Io::ConnectionRefused)) => {
            "the connection was refused"
        }
        (K::ConnectionFailed | K::Io, _, Some(Io::ConnectionReset)) => "the connection was reset",
        // ureq's error for a peer that closes before answering.
        (K::ConnectionFailed | K::Io, _, Some(Io::ConnectionAborted)) => {
            "the connection closed unexpectedly"
        }
        (K::ConnectionFailed, _, _) => "the connection failed",
        _ => return None,
    })
}

enum Body<'a> {
    Form(Vec<(&'a str, &'a str)>),
    Json(Value),
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ----- The device-code flow ----------------------------------------------------------------------

/// What the player types at the verification page.
#[derive(Clone, PartialEq)]
pub struct DeviceCode {
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_at: u64,
    device_code: String,
}

impl std::fmt::Debug for DeviceCode {
    // The device code can be traded for tokens once the player approves: never shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .finish_non_exhaustive()
    }
}

/// The Microsoft tokens; the access token only lasts for the Xbox step.
pub struct MsTokens {
    access: String,
    refresh: String,
}

impl std::fmt::Debug for MsTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MsTokens(<hidden>)")
    }
}

pub enum Poll {
    Pending,
    /// The server asked to poll less often: wait 5 s more.
    SlowDown,
    /// No answer: the player may still be in the browser, so the wait goes on, less often
    /// (RFC 8628 §3.5). The text is the card if the code runs out.
    Unreachable(String),
    /// The service was busy (429, 5xx, with or without an OAuth `error`): wait longer, as for
    /// `Unreachable`, but an expiry after it still says the code expired.
    Busy,
    Done(MsTokens),
}

pub fn device_code(ep: &Endpoints, client_id: &str) -> Result<DeviceCode, String> {
    let (status, v) = send(
        request_to("POST", &format!("{}/devicecode", ep.microsoft)),
        Some(Body::Form(vec![("client_id", client_id), ("scope", SCOPE)])),
        "Microsoft",
    )?;
    match (
        status,
        str_field(&v, "user_code"),
        str_field(&v, "device_code"),
    ) {
        (200, Some(user_code), Some(device_code)) => Ok(DeviceCode {
            user_code,
            verification_uri: str_field(&v, "verification_uri")
                .unwrap_or_else(|| "https://www.microsoft.com/link".into()),
            interval: v
                .get("interval")
                .and_then(Value::as_u64)
                .unwrap_or(5)
                .clamp(1, 60),
            // The service's numbers, bounded: Instant + a huge interval panics the sign-in thread.
            expires_at: now().saturating_add(
                v.get("expires_in")
                    .and_then(Value::as_u64)
                    .unwrap_or(900)
                    .min(3600),
            ),
            device_code,
        }),
        _ => Err(oauth_error(&v)),
    }
}

/// The OAuth error codes as messages for the player.
fn oauth_error(v: &Value) -> String {
    match v.get("error").and_then(Value::as_str) {
        Some("authorization_declined") => "Sign-in was declined in the browser.".into(),
        Some("expired_token") => "The sign-in code expired. Start again.".into(),
        Some("bad_verification_code") => "The sign-in code was not recognised. Start again.".into(),
        Some("invalid_grant") => SIGN_IN_AGAIN.into(),
        Some("invalid_client" | "unauthorized_client") => {
            "Microsoft refused this launcher's app registration (client ID).".into()
        }
        // Any other code is the server's text: it reaches neither the card nor the log.
        Some(_) | None => "Microsoft sign-in failed.".into(),
    }
}

/// One poll of the token endpoint while the player signs in.
pub fn poll(ep: &Endpoints, client_id: &str, code: &DeviceCode) -> Result<Poll, String> {
    let sent = send(
        request_to("POST", &format!("{}/token", ep.microsoft)),
        Some(Body::Form(vec![
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", client_id),
            ("device_code", &code.device_code),
        ])),
        "Microsoft",
    );
    let (status, v) = match sent {
        Ok(answer) => answer,
        Err(unreachable) => return Ok(Poll::Unreachable(unreachable)),
    };
    match v.get("error").and_then(Value::as_str) {
        Some("authorization_pending") => return Ok(Poll::Pending),
        Some("slow_down") => return Ok(Poll::SlowDown),
        // Microsoft's busy answers usually carry an `error` (temporarily_unavailable,
        // server_error); real OAuth refusals come back as 400/401.
        _ if status == 429 || status >= 500 => return Ok(Poll::Busy),
        _ => {}
    }
    ms_tokens(status, &v).map(Poll::Done)
}

fn ms_tokens(status: u16, v: &Value) -> Result<MsTokens, String> {
    match (
        status,
        str_field(v, "access_token"),
        str_field(v, "refresh_token"),
    ) {
        (200, Some(access), Some(refresh)) => Ok(MsTokens { access, refresh }),
        _ => Err(oauth_error(v)),
    }
}

/// Wait for the player to finish in the browser, polling as asked, until the code expires or
/// `cancelled` says stop.
pub fn wait_for_sign_in(
    ep: &Endpoints,
    client_id: &str,
    code: &DeviceCode,
    cancelled: &dyn Fn() -> bool,
) -> Result<MsTokens, String> {
    // The interval Microsoft asked for, raised by slow_down; failed polls back off from it and a
    // pending answer returns to it, so a sign-in finished in the browser is noticed soon.
    let mut base = code.interval;
    let mut interval = base;
    // The last poll's failure, shown instead of "expired" when the code runs out after it.
    let mut failed = None;
    loop {
        let until = std::time::Instant::now() + Duration::from_secs(interval);
        loop {
            if cancelled() {
                return Err("Sign-in cancelled.".into());
            }
            // Don't leave a spent code on screen through a long poll backoff or a sleep.
            if now() >= code.expires_at {
                return Err(
                    failed.unwrap_or_else(|| "The sign-in code expired. Start again.".into())
                );
            }
            if std::time::Instant::now() >= until {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        match poll(ep, client_id, code)? {
            Poll::Pending => {
                failed = None;
                interval = base;
            }
            Poll::SlowDown => {
                failed = None;
                base = (base + 5).min(60);
                interval = base;
            }
            Poll::Unreachable(why) => {
                failed = Some(why);
                interval = (interval * 2).min(60);
            }
            Poll::Busy => {
                failed = None;
                interval = (interval * 2).min(60);
            }
            Poll::Done(tokens) => return Ok(tokens),
        }
    }
}

fn refresh_ms(ep: &Endpoints, client_id: &str, refresh: &str) -> Result<MsTokens, String> {
    let (status, v) = send(
        request_to("POST", &format!("{}/token", ep.microsoft)),
        Some(Body::Form(vec![
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh),
            ("scope", SCOPE),
        ])),
        "Microsoft",
    )?;
    ms_tokens(status, &v)
}

// ----- Xbox Live, XSTS, Minecraft ----------------------------------------------------------------

/// The XSTS `XErr` codes, as the official launcher explains them.
fn xsts_error(code: u64) -> String {
    let code_str = code.to_string();
    let args = [("code", code_str.as_str())];
    match code {
        2148916233 => crate::i18n::trf(
            "This Microsoft account has no Xbox profile yet (error {code}). Sign in once at xbox.com to create one, then try again.",
            &args,
        ),
        2148916235 => crate::i18n::trf(
            "Xbox Live is not available in your country or region (error {code}).",
            &args,
        ),
        2148916236 | 2148916237 => crate::i18n::trf(
            "This account needs adult verification on xbox.com before it can play (error {code}).",
            &args,
        ),
        2148916238 => crate::i18n::trf(
            "This is a child account (error {code}): an adult needs to add this account to a Microsoft family in Microsoft family settings ({url}).",
            &[
                ("code", code_str.as_str()),
                ("url", horizon_addresses::MICROSOFT_FAMILY),
            ],
        ),
        _ => crate::i18n::trf("Xbox Live refused the sign-in (error {code}).", &args),
    }
}

/// The Minecraft access token from the Microsoft one, through Xbox Live and XSTS.
struct Minecraft {
    token: String,
    expires_at: u64,
    xuid: Option<String>,
}

fn minecraft_login(
    ep: &Endpoints,
    ms_access: &str,
    progress: &dyn Fn(session::Phase),
) -> Result<Minecraft, String> {
    progress(session::Phase::Xbox);
    let (status, xbl) = send(
        request_to("POST", &ep.xbox_user),
        Some(Body::Json(json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": format!("d={ms_access}"),
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT",
        }))),
        "Xbox Live",
    )?;
    let xbl_token = str_field(&xbl, "Token")
        .filter(|_| status == 200)
        .ok_or("Xbox Live refused the sign-in.")?;
    let (status, xsts) = send(
        request_to("POST", &ep.xsts),
        Some(Body::Json(json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT",
        }))),
        "Xbox Live",
    )?;
    if let Some(code) = xsts.get("XErr").and_then(Value::as_u64) {
        log_line(format_args!("Horizon: XSTS refused sign-in: XErr={code}"));
        return Err(xsts_error(code));
    }
    let claims = xsts.pointer("/DisplayClaims/xui/0");
    let (Some(xsts_token), Some(uhs)) = (
        str_field(&xsts, "Token").filter(|_| status == 200),
        claims.and_then(|c| str_field(c, "uhs")),
    ) else {
        return Err("Xbox Live refused the sign-in.".into());
    };
    let xuid = claims.and_then(|c| str_field(c, "xid"));
    progress(session::Phase::Minecraft);
    let (token, expires_in) = minecraft_token(ep, &format!("XBL3.0 x={uhs};{xsts_token}"))?;
    Ok(Minecraft {
        token,
        expires_at: now().saturating_add(expires_in.min(7 * 86_400)),
        xuid,
    })
}

/// The Minecraft access token and its lifetime from the XSTS one (`XBL3.0 x=<uhs>;<token>`).
/// `launcher/login` first: a new account's token from `login_with_xbox` names no profile, so
/// joining an online-mode server answers "Profile not found" (found and diagnosed by
/// martipops). `login_with_xbox` stays the fallback, so a sign-in that worked before still does
/// when the other refuses.
fn minecraft_token(ep: &Endpoints, xtoken: &str) -> Result<(String, u64), String> {
    let lifetime = |v: &Value| v.get("expires_in").and_then(Value::as_u64).unwrap_or(86400);
    let launcher = send(
        request_to("POST", &format!("{}/launcher/login", ep.minecraft)),
        Some(Body::Json(
            json!({ "xtoken": xtoken, "platform": "PC_LAUNCHER" }),
        )),
        "the Minecraft services",
    );
    if let Ok((200, v)) = &launcher {
        if let Some(token) = str_field(v, "access_token") {
            return Ok((token, lifetime(v)));
        }
    }
    let (status, mc) = send(
        request_to(
            "POST",
            &format!("{}/authentication/login_with_xbox", ep.minecraft),
        ),
        Some(Body::Json(json!({ "identityToken": xtoken }))),
        "the Minecraft services",
    )?;
    match (status, str_field(&mc, "access_token")) {
        (200, Some(token)) => Ok((token, lifetime(&mc))),
        // New Azure apps are refused until Mojang approves them (Minecraft API access).
        (403, _) => Err(
            "The Minecraft services refused this launcher: its app is not approved by Mojang yet."
                .into(),
        ),
        (429, _) => Err("Too many sign-ins in a short time. Wait a minute and try again.".into()),
        _ => Err("The Minecraft services refused the sign-in.".into()),
    }
}

fn bearer(request: Request, token: &str) -> Request {
    request.set("Authorization", &format!("Bearer {token}"))
}

enum ServiceError {
    Unauthorized,
    Other(String),
}

impl ServiceError {
    fn into_message(self, unauthorized_msg: &str) -> String {
        match self {
            Self::Unauthorized => unauthorized_msg.into(),
            Self::Other(msg) => msg,
        }
    }
}

impl From<String> for ServiceError {
    fn from(msg: String) -> Self {
        Self::Other(msg)
    }
}

/// Whether the account owns Minecraft: Java Edition (Game Pass included).
fn owns_game(ep: &Endpoints, token: &str) -> Result<bool, ServiceError> {
    let (status, v) = send(
        bearer(
            request_to("GET", &format!("{}/entitlements/mcstore", ep.minecraft)),
            token,
        ),
        None,
        "the Minecraft services",
    )?;
    if status == 401 {
        return Err(ServiceError::Unauthorized);
    }
    if status != 200 {
        return Err(ServiceError::Other(
            "Could not check which games this account owns.".into(),
        ));
    }
    Ok(v.get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|i| {
                matches!(
                    i.get("name").and_then(Value::as_str),
                    Some("game_minecraft" | "product_minecraft")
                )
            })
        }))
}

/// A Minecraft profile, as the launcher shows and remembers it (no secrets).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    /// The profile UUID without dashes.
    pub uuid: String,
    pub name: String,
    /// The active skin's URL (textures.minecraft.net) and model ("classic" or "slim").
    #[serde(default)]
    pub skin: Option<(String, String)>,
    #[serde(default)]
    pub cape: Option<String>,
}

/// The Minecraft profile, or none if the service returned HTTP 404 for this sign-in.
fn profile(ep: &Endpoints, token: &str) -> Result<Option<Account>, ServiceError> {
    let (status, v) = send(
        bearer(
            request_to("GET", &format!("{}/minecraft/profile", ep.minecraft)),
            token,
        ),
        None,
        "the Minecraft services",
    )?;
    if status == 401 {
        return Err(ServiceError::Unauthorized);
    }
    if status == 404 {
        return Ok(None);
    }
    let (200, Some(uuid), Some(name)) = (status, str_field(&v, "id"), str_field(&v, "name")) else {
        return Err(ServiceError::Other(
            crate::i18n::tr("Could not read the Minecraft profile.").into(),
        ));
    };
    let active = |key: &str| {
        v.get(key)
            .and_then(Value::as_array)
            .and_then(|list| {
                list.iter()
                    .find(|s| s.get("state").and_then(Value::as_str) == Some("ACTIVE"))
            })
            .cloned()
    };
    Ok(Some(Account {
        uuid: uuid.replace('-', "").to_lowercase(),
        name,
        skin: active("skins").and_then(|s| {
            Some((
                str_field(&s, "url")?,
                str_field(&s, "variant")
                    .unwrap_or_else(|| "CLASSIC".into())
                    .to_lowercase(),
            ))
        }),
        cape: active("capes").and_then(|c| str_field(&c, "url")),
    }))
}

/// What the launcher saves for one account.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Secrets {
    refresh_token: String,
    #[serde(default)]
    sign_in_required: bool,
    minecraft_token: String,
    minecraft_expires_at: u64,
    #[serde(default)]
    xuid: Option<String>,
    /// The last answer the Minecraft services gave: whether the account owns the game. It is
    /// kept here, beside the tokens, so that no plain file can say yes. Accounts saved before it
    /// existed passed the same check at sign-in, which refuses everyone else.
    #[serde(default = "owned_at_sign_in")]
    owns: bool,
    /// When the services last answered [`Self::owns`] (Unix seconds; 0: not known, as for
    /// accounts saved before it existed, which are asked at their next Play).
    #[serde(default)]
    owns_checked_at: u64,
}
fn owned_at_sign_in() -> bool {
    true
}
impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(<hidden>)")
    }
}

/// From Microsoft tokens to a ready account: Xbox, XSTS, Minecraft, ownership, profile.
pub fn finish_sign_in(ep: &Endpoints, ms: MsTokens) -> Result<(Account, Secrets), String> {
    finish_sign_in_with_progress(ep, ms, &|_| {})
}

pub fn finish_sign_in_with_progress(
    ep: &Endpoints,
    ms: MsTokens,
    progress: &dyn Fn(session::Phase),
) -> Result<(Account, Secrets), String> {
    let mc = minecraft_login(ep, &ms.access, progress)?;
    progress(session::Phase::Ownership);
    if !owns_game(ep, &mc.token)
        .map_err(|e| e.into_message("Could not check which games this account owns."))?
    {
        return Err(DOES_NOT_OWN.into());
    }
    progress(session::Phase::Profile);
    // Ownership succeeded. Give a missing profile one more read before asking the
    // player to check their account. Keep the same sign-in and require a real profile.
    let read = || {
        profile(ep, &mc.token)
            .map_err(|e| e.into_message(crate::i18n::tr("Could not read the Minecraft profile.")))
    };
    let account = match read()? {
        Some(account) => account,
        None => read()?.ok_or_else(|| crate::i18n::tr("Minecraft returned no Java profile for this sign-in (HTTP 404). Choose the Microsoft account you use in the official launcher or check your profile at minecraft.net."))?,
    };
    Ok((account, Secrets::new(ms.refresh, mc)))
}

impl Secrets {
    /// A sign-in that just passed the ownership check.
    fn new(refresh_token: String, mc: Minecraft) -> Self {
        Self {
            refresh_token,
            sign_in_required: false,
            minecraft_token: mc.token,
            minecraft_expires_at: mc.expires_at,
            xuid: mc.xuid,
            owns: true,
            owns_checked_at: now(),
        }
    }

    /// Whether Play may start on what is kept, without asking the services, at `now`: a token
    /// that needs no renewal and an "owns the game" answer younger than [`OWNERSHIP_TRUSTED`].
    fn trusted_at(&self, now: u64) -> bool {
        self.owns
            && !self.sign_in_required
            && !self.token_due(now)
            && now
                .checked_sub(self.owns_checked_at)
                .is_some_and(|age| age < OWNERSHIP_TRUSTED)
    }

    /// Whether the Minecraft token has less than Play's margin left at `now`.
    fn token_due(&self, now: u64) -> bool {
        self.minecraft_expires_at <= now + RENEW_BEFORE
    }
}

/// What asking the Minecraft services again found for one account.
enum Check {
    /// It owns the game: its profile as it is now (the name may have changed) and its tokens.
    Owns(Account, Secrets),
    /// Not asked: it owned the game at a recent check and its token needs no renewal
    /// ([`Secrets::trusted_at`]). The profile is the one kept.
    Trusted(Account, Secrets),
    /// The services said it doesn't own the game (or has no profile any more).
    DoesNot(Secrets),
    /// No answer (no network, a sign-in that can't be renewed): the last answer stands.
    NoAnswer(String, Secrets),
}

/// The owner gate's check of `account` at Play: its kept answer when that is recent and its token
/// needs no renewal, else [`check_with`]'s.
fn check(ep: &Endpoints, client_id: Option<&str>, account: &Account, secrets: Secrets) -> Check {
    if secrets.trusted_at(now()) {
        return Check::Trusted(account.clone(), secrets);
    }
    check_with(ep, client_id, account, secrets, false, &|_| {})
}

/// Renews the Minecraft token through the refresh token, keeping the ownership answer and when
/// it was asked ([`Secrets::owns_checked_at`]): a renewal alone does not stale the answer.
fn renew_secrets(
    ep: &Endpoints,
    client_id: Option<&str>,
    secrets: &mut Secrets,
    progress: &dyn Fn(session::Phase),
) -> Result<(), String> {
    progress(session::Phase::Microsoft);
    let renewed = client_id
        .ok_or_else(|| NOT_CONFIGURED.to_string())
        .and_then(|id| refresh_ms(ep, id, &secrets.refresh_token));
    let ms = match renewed {
        Ok(ms) => ms,
        Err(e) => {
            secrets.sign_in_required = e == SIGN_IN_AGAIN;
            return Err(e);
        }
    };
    // Microsoft can rotate its refresh credential even if a later service fails.
    secrets.refresh_token = ms.refresh;
    let mc = minecraft_login(ep, &ms.access, progress)?;
    *secrets = Secrets {
        owns: secrets.owns,
        owns_checked_at: secrets.owns_checked_at,
        ..Secrets::new(secrets.refresh_token.clone(), mc)
    };
    Ok(())
}

fn check_ownership_and_profile(
    ep: &Endpoints,
    token: &str,
    progress: &dyn Fn(session::Phase),
) -> Result<(Option<Account>, &'static str), ServiceError> {
    progress(session::Phase::Ownership);
    if !owns_game(ep, token)? {
        return Ok((None, "Could not check which games this account owns."));
    }
    progress(session::Phase::Profile);
    match profile(ep, token) {
        Ok(p) => Ok((p, "")),
        Err(e) => Err(e),
    }
}

fn check_with(
    ep: &Endpoints,
    client_id: Option<&str>,
    account: &Account,
    mut secrets: Secrets,
    force: bool,
    progress: &dyn Fn(session::Phase),
) -> Check {
    if secrets.sign_in_required {
        return Check::NoAnswer(SIGN_IN_AGAIN.into(), secrets);
    }
    let mut refreshed = false;
    if force || secrets.minecraft_expires_at <= now() + RENEW_BEFORE {
        if let Err(e) = renew_secrets(ep, client_id, &mut secrets, progress) {
            return Check::NoAnswer(e, secrets);
        }
        refreshed = true;
    }
    let mut result = check_ownership_and_profile(ep, &secrets.minecraft_token, progress);
    if matches!(result, Err(ServiceError::Unauthorized)) && !refreshed {
        if let Err(e) = renew_secrets(ep, client_id, &mut secrets, progress) {
            return Check::NoAnswer(e, secrets);
        }
        result = check_ownership_and_profile(ep, &secrets.minecraft_token, progress);
    }
    match result {
        Err(ServiceError::Unauthorized) => Check::NoAnswer(
            "Could not check which games this account owns.".into(),
            secrets,
        ),
        Err(ServiceError::Other(e)) => Check::NoAnswer(e, secrets),
        Ok((None, _)) => Check::DoesNot(Secrets {
            owns: false,
            owns_checked_at: now(),
            ..secrets
        }),
        Ok((Some(p), _)) if p.uuid != account.uuid => Check::NoAnswer(
            OTHER_PROFILE.into(),
            Secrets {
                sign_in_required: true,
                ..secrets
            },
        ),
        Ok((Some(p), _)) => Check::Owns(
            p,
            Secrets {
                owns: true,
                owns_checked_at: now(),
                ..secrets
            },
        ),
    }
}

// ----- The keychain --------------------------------------------------------------------------------

/// Credential storage in the system keychain, the encrypted file or memory.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    /// Reads several secrets, in order, from one snapshot where the store can. The default asks
    /// [`Self::get`] for each key; one key's error doesn't stop the others.
    fn get_many(&self, keys: &[&str]) -> Vec<Result<Option<String>, String>> {
        keys.iter().map(|key| self.get(key)).collect()
    }
    /// Whether any of `keys` holds a secret `matches` accepts, reading in order and asking for no
    /// later key once it does: a keychain read can wait on an unlock prompt. Stores that batch
    /// reads override this to read one snapshot without making later keychain reads eager.
    fn any_matching(&self, keys: &[&str], matches: &mut dyn FnMut(&str) -> bool) -> bool {
        keys.iter().any(|key| match self.get(key) {
            Ok(Some(secret)) => matches(&secret),
            _ => false,
        })
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
    /// Only the layered Linux store can move a saved sign-in across sessions.
    #[cfg(target_os = "linux")]
    fn keep_for_game_mode(&self, _uuid: &str, _keep: bool) -> Result<(), String> {
        Err(crate::i18n::tr("Sign-in storage is unavailable in this launcher.").into())
    }
    /// False for memory: secrets are gone when the launcher closes.
    fn persistent(&self) -> bool;
    /// Whether `error`, from a call here, only says the answer is still to come (an unlock prompt
    /// left open), not that the store refused.
    fn still_waiting(&self, _error: &str) -> bool {
        false
    }
    /// A shared lock for read/renew/write operations; memory stores need only the process lock.
    fn lock_file(&self) -> Option<PathBuf> {
        None
    }
    /// The in-process half of that lock. The system keychain is one per computer, so every
    /// handle to it shares the process-wide lock; a memory store's secrets are its own, and so
    /// is its lock: two of them (one per unit test) never wait for each other.
    fn operations(&self) -> &Mutex<()> {
        session::process_lock()
    }
}

#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>, Mutex<()>);
impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned())
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.into(), secret.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        Ok(())
    }
    fn persistent(&self) -> bool {
        false
    }
    fn operations(&self) -> &Mutex<()> {
        &self.1
    }
}

/// How long a call to the system keyring may take before the launcher gives up on it (#12179). An
/// unlock prompt the player is typing a password into counts as an answer still coming, so this is
/// longer than a working keyring ever takes, short enough that Play says what is wrong.
pub const KEYCHAIN_WAIT: Duration = Duration::from_secs(20);

/// What the launcher says when the system keyring didn't answer within `wait`.
pub fn keyring_no_answer(wait: Duration) -> String {
    crate::i18n::trf(
        "Your system keyring didn't answer within {seconds} seconds. Make sure it is running and unlocked, then restart the launcher.",
        &[("seconds", &wait.as_secs().max(1).to_string())],
    )
}

/// One call to a [`Bounded`] keyring: its answer, or that the caller gave up on it.
struct Call<T> {
    answer: Option<T>,
    gave_up: bool,
}

/// A keyring whose calls give up after `wait` (#12179): a Secret Service that never answers (a
/// stuck KWallet or GNOME Keyring daemon) otherwise holds the account lock forever, and Play stays
/// on "Starting…" with nothing said. Each call runs on a thread of its own; one given up on keeps
/// running there, and while it does, later calls fail at once instead of piling up behind it. Once it
/// ends, the keyring is asked again.
pub struct Bounded {
    keyring: std::sync::Arc<dyn SecretStore>,
    wait: Duration,
    calls: std::sync::Arc<Mutex<Calls>>,
    /// Where a wallet's late answers are counted ([`Self::wallet`]).
    late_answers: Option<&'static std::sync::atomic::AtomicU64>,
}

/// The calls of a [`Bounded`] keyring that haven't ended.
#[derive(Default)]
struct Calls {
    running: usize,
    /// Those of them given up on.
    stuck: usize,
    /// A call given up on has answered since the last time none was running.
    answered_late: bool,
    /// What a call given up on was refused with, until the next call says it.
    refused_late: Option<String>,
}

/// How often the Linux wallet answered after the launcher had given up on it ([`Bounded::wallet`]).
static WALLET_LATE_ANSWERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How often the player's wallet was unlocked after the launcher had given up on it: the window
/// reads the sign-ins again when it grows. Always 0 on macOS and Windows.
pub fn late_answers() -> u64 {
    WALLET_LATE_ANSWERS.load(std::sync::atomic::Ordering::SeqCst)
}

impl Bounded {
    pub fn new(keyring: impl SecretStore + 'static, wait: Duration) -> Self {
        Self {
            keyring: std::sync::Arc::new(keyring),
            wait,
            calls: Default::default(),
            late_answers: None,
        }
    }

    /// A wallet the player unlocks once for everything in it (the Secret Service). `late_answers`
    /// grows when it answered a call given up on, but only once no call is waiting any more, so what
    /// is read again then finds it answering. A late refusal (the prompt dismissed) isn't counted,
    /// even beside an answer, and the next call gets it instead of another prompt.
    pub fn wallet(
        keyring: impl SecretStore + 'static,
        wait: Duration,
        late_answers: &'static std::sync::atomic::AtomicU64,
    ) -> Self {
        Self {
            late_answers: Some(late_answers),
            ..Self::new(keyring, wait)
        }
    }

    fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn SecretStore) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let no_answer = || {
            let said = keyring_no_answer(self.wait);
            log_line(format_args!("Horizon: {said}"));
            Err(said)
        };
        {
            let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
            if calls.stuck > 0 {
                drop(calls);
                return no_answer();
            }
            if let Some(refused) = calls.refused_late.take() {
                return Err(refused);
            }
            calls.running += 1;
        }
        let call = std::sync::Arc::new((
            Mutex::new(Call::<Result<T, String>> {
                answer: None,
                gave_up: false,
            }),
            std::sync::Condvar::new(),
        ));
        let (keyring, theirs) = (self.keyring.clone(), call.clone());
        let (calls, late_answers) = (self.calls.clone(), self.late_answers);
        let spawned = std::thread::Builder::new()
            .name("keyring".into())
            .spawn(move || {
                let answer = f(keyring.as_ref());
                let (slot, done) = &*theirs;
                let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                let mut calls = calls.lock().unwrap_or_else(|e| e.into_inner());
                calls.running -= 1;
                if slot.gave_up {
                    calls.stuck -= 1;
                    if late_answers.is_some() {
                        match answer {
                            Ok(_) => calls.answered_late = true,
                            Err(why) => _ = calls.refused_late.get_or_insert(why),
                        }
                    }
                } else {
                    slot.answer = Some(answer);
                    done.notify_one();
                }
                if calls.running == 0
                    && std::mem::take(&mut calls.answered_late)
                    && calls.refused_late.is_none()
                {
                    if let Some(late_answers) = late_answers {
                        late_answers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        if let Err(e) = spawned {
            self.calls.lock().unwrap_or_else(|e| e.into_inner()).running -= 1;
            return Err(e.to_string());
        }
        let (slot, done) = &*call;
        let slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        let (mut slot, _) = done
            .wait_timeout_while(slot, self.wait, |call| call.answer.is_none())
            .unwrap_or_else(|e| e.into_inner());
        if let Some(answer) = slot.answer.take() {
            return answer;
        }
        // Under the call's lock: the thread, when it ends, sees this and counts itself back.
        slot.gave_up = true;
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).stuck += 1;
        drop(slot);
        no_answer()
    }
}

impl SecretStore for Bounded {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let key = key.to_string();
        self.call(move |keyring| keyring.get(&key))
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        let (key, secret) = (key.to_string(), secret.to_string());
        self.call(move |keyring| keyring.set(&key, &secret))
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        let key = key.to_string();
        self.call(move |keyring| keyring.delete(&key))
    }
    fn persistent(&self) -> bool {
        self.keyring.persistent()
    }
    fn still_waiting(&self, error: &str) -> bool {
        error == keyring_no_answer(self.wait)
    }
    fn lock_file(&self) -> Option<PathBuf> {
        self.keyring.lock_file()
    }
    fn operations(&self) -> &Mutex<()> {
        self.keyring.operations()
    }
}

/// The secrets file in the launcher's data folder on macOS and when no wallet answers (#5095): many Linux
/// systems run no Secret Service, and sign-ins would otherwise last one run. One JSON object, key
/// to secret, encrypted with a key of this computer's ([`seal`]), readable and writable by the
/// player only (0600 on Unix), replaced whole on every write. A lock file beside it keeps each read-modify-replace whole across every launcher and CLI
/// process. On Linux and FreeBSD the wallet takes its secrets back when available ([`Layered`]).
pub struct FileStore {
    path: PathBuf,
}

/// The secrets file's name in the launcher's data folder.
pub const SECRETS_FILE: &str = "account-secrets.json";

impl FileStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The launcher's own: [`SECRETS_FILE`] in its data folder.
    pub fn launcher() -> Self {
        Self::new(crate::backend::data_dir().join(SECRETS_FILE))
    }

    fn shown(&self, e: std::io::Error) -> String {
        format!("{}: {e}", self.path.display())
    }

    /// Runs `f` holding the file's lock (`account-secrets.lock`): other processes wait.
    fn locked<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.holding("lock", f)
    }

    /// Runs `f` holding the lock file `account-secrets.<name>`, made if need be.
    fn holding<T>(&self, name: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| self.shown(e))?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension(name))
            .map_err(|e| self.shown(e))?;
        lock.lock().map_err(|e| self.shown(e))?;
        // Closing the file releases the lock, after `f` whatever it answers.
        f()
    }

    /// Whether the file holds a sign-in: not only sign-out marks, and readable.
    fn holds_secrets(&self) -> bool {
        if !self.path.exists() {
            return false;
        }
        self.locked(|| {
            Ok(self.read_snapshot()?.iter().any(|(key, secret)| {
                secret != SIGNED_OUT
                    && (!cfg!(target_os = "macos") || key != crate::tailscale::TOKEN_KEY)
            }))
        })
        .unwrap_or(false)
    }

    /// The file's decrypted and parsed entries, read, decrypted and parsed on every call so an
    /// external change is always seen. Caller holds the lock.
    fn read_snapshot(
        &self,
    ) -> Result<std::sync::Arc<std::collections::BTreeMap<String, String>>, String> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(std::sync::Arc::new(Default::default()));
            }
            Err(e) => return Err(self.shown(e)),
        };
        // Only where the file breaks: serde's own message can quote what the file holds.
        let (json, old) = self.unseal(&bytes)?.ok_or_else(|| {
            format!(
                "{} can't be read on this computer: it was written on another one, or changed. \
                 Remove it and sign in again.",
                self.path.display()
            )
        })?;
        let secrets: std::collections::BTreeMap<String, String> = serde_json::from_slice(&json)
            .map_err(|e| {
                format!(
                    "{} can't be read ({:?} error at line {}, column {}).",
                    self.path.display(),
                    e.classify(),
                    e.line(),
                    e.column()
                )
            })?;
        let entries = std::sync::Arc::new(secrets);
        // Sealed under the old key: sealed again under this install's. Every read runs under the
        // lock; a write that fails leaves the old file, read again next time.
        if old {
            let _ = self.write(&entries);
        }
        Ok(entries)
    }

    /// Replaces the file with `secrets` through a temporary file of this write's own beside it, so
    /// a crash leaves the old file or the new one; removes it when there are none left.
    fn write(&self, secrets: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
        if secrets.is_empty() {
            return match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(self.shown(e)),
                _ => Ok(()),
            };
        }
        static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("json.{}.{n}.tmp", std::process::id()));
        let json = serde_json::to_vec(secrets).map_err(|e| e.to_string())?;
        let sealed = self.seal(&json)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = options.open(&tmp).and_then(|mut file| {
            std::io::Write::write_all(&mut file, &sealed)?;
            file.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &self.path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(self.shown(e));
        }
        Ok(())
    }

    /// The file's entry for `key`, if the file is there.
    fn entry(&self, key: &str) -> Result<Option<String>, String> {
        if !self.path.exists() {
            return Ok(None);
        }
        self.locked(|| Ok(self.read_snapshot()?.get(key).cloned()))
    }

    /// Everything the file holds, if it is there.
    fn entries(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
        if !self.path.exists() {
            return Ok(Default::default());
        }
        self.locked(|| Ok((*self.read_snapshot()?).clone()))
    }

    fn snapshot(
        &self,
    ) -> Result<std::sync::Arc<std::collections::BTreeMap<String, String>>, String> {
        if !self.path.exists() {
            return Ok(std::sync::Arc::new(std::collections::BTreeMap::new()));
        }
        self.locked(|| self.read_snapshot())
    }

    fn put(&self, key: &str, value: &str) -> Result<(), String> {
        self.locked(|| {
            let mut secrets = (*self.read_snapshot()?).clone();
            // Refresh can also come from a run whose wallet is already away.
            let value = if value != SIGNED_OUT && secrets.get(key).is_some_and(|s| storage::kept(s))
            {
                storage::marked(value, true)?
            } else {
                value.into()
            };
            secrets.insert(key.into(), value);
            self.write(&secrets)
        })
    }

    /// The keychain took `key`: removes its entry if it still holds `before`, what was read before
    /// the keychain call. Whether the file still has an entry for it: one another process wrote
    /// since stays, and is read first.
    fn settle(&self, key: &str, before: Option<&str>) -> Result<bool, String> {
        if !self.path.exists() {
            return Ok(false);
        }
        self.locked(|| {
            let secrets = self.read_snapshot()?;
            if before.is_some() && secrets.get(key).map(String::as_str) == before {
                let mut secrets = (*secrets).clone();
                secrets.remove(key);
                self.write(&secrets)?;
                return Ok(false);
            }
            Ok(secrets.contains_key(key))
        })
    }

    /// [`Self::settle`] for several keys the keychain took, from one read and at most one rewrite.
    /// Each returned bool says whether its key is still in the file.
    fn settle_many(&self, handed: &[(String, String)]) -> Result<Vec<(String, bool)>, String> {
        if handed.is_empty() {
            return Ok(Vec::new());
        }
        if !self.path.exists() {
            return Ok(handed.iter().map(|(key, _)| (key.clone(), false)).collect());
        }
        self.locked(|| {
            let entries = self.read_snapshot()?;
            let mut updated = None;
            let mut still_there = Vec::with_capacity(handed.len());
            for (key, before) in handed {
                if entries.get(key).map(String::as_str) == Some(before.as_str()) {
                    let secrets = updated.get_or_insert_with(|| (*entries).clone());
                    secrets.remove(key);
                    still_there.push((key.clone(), false));
                } else {
                    still_there.push((key.clone(), entries.contains_key(key)));
                }
            }
            if let Some(secrets) = updated {
                self.write(&secrets)?;
            }
            Ok(still_there)
        })
    }

    /// The install's own secret beside the file (`account-secrets.key`): 32 random bytes, readable
    /// and writable by the player only, made at the first write when `make`. `None` when it isn't
    /// there and not made.
    fn install_secret(&self, make: bool) -> Result<Option<[u8; 32]>, String> {
        let path = self.path.with_extension("key");
        match std::fs::read(&path) {
            Ok(bytes) => <[u8; 32]>::try_from(bytes).map(Some).map_err(|_| {
                format!(
                    "{} is damaged. Remove it and {} and sign in again.",
                    path.display(),
                    self.path.display()
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && make => {
                let mut secret = [0u8; 32];
                getrandom::fill(&mut secret).map_err(|e| e.to_string())?;
                // Whole or not at all, as the secrets file: a temporary file, then a rename.
                let tmp = path.with_extension(format!("key.{}.tmp", std::process::id()));
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                let written = options.open(&tmp).and_then(|mut file| {
                    std::io::Write::write_all(&mut file, &secret)?;
                    file.sync_all()
                });
                if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &path)) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("{}: {e}", path.display()));
                }
                Ok(Some(secret))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// `json` sealed for the file ([`SEALED`]), under [`file_key`] with this install's secret.
    fn seal(&self, json: &[u8]) -> Result<Vec<u8>, String> {
        use chacha20poly1305::{aead::Aead, KeyInit};
        let key = file_key(&self.install_secret(true)?.expect("made"));
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
        let sealed = chacha20poly1305::ChaCha20Poly1305::new(&key)
            .encrypt(&nonce.into(), json)
            .map_err(|_| "the secrets couldn't be sealed".to_string())?;
        Ok([SEALED, &nonce, &sealed].concat())
    }

    /// What [`Self::seal`] sealed, and whether it was sealed in format 1 ([`SEALED_V1`]), to seal
    /// again; `None` for a file in another format, changed, sealed on another computer or by
    /// another install, or whose install secret is gone.
    fn unseal(&self, bytes: &[u8]) -> Result<Option<(Vec<u8>, bool)>, String> {
        use chacha20poly1305::{aead::Aead, KeyInit};
        let (key, old, rest) = if let Some(rest) = bytes.strip_prefix(SEALED) {
            let Some(secret) = self.install_secret(false)? else {
                return Ok(None);
            };
            (file_key(&secret), false, rest)
        } else if let Some(rest) = bytes.strip_prefix(SEALED_V1) {
            (file_key_v1(), true, rest)
        } else {
            return Ok(None);
        };
        let Some((nonce, sealed)) = rest.split_at_checked(12) else {
            return Ok(None);
        };
        let nonce: [u8; 12] = nonce.try_into().expect("12 bytes");
        Ok(chacha20poly1305::ChaCha20Poly1305::new(&key)
            .decrypt(&nonce.into(), sealed)
            .ok()
            .map(|json| (json, old)))
    }
}

/// The secrets file's first bytes: format 2, the JSON sealed with ChaCha20-Poly1305 under
/// [`file_key`], then a random 12-byte nonce and the ciphertext with its tag.
const SEALED: &[u8] = b"HZSECv2\n";

/// Format 1, sealed under [`file_key_v1`]: still read, and sealed again in format 2 at once.
const SEALED_V1: &[u8] = b"HZSECv1\n";

/// This computer's identity: `/etc/machine-id` on Linux, `/etc/hostid` on FreeBSD.
fn machine_id() -> Option<Vec<u8>> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id", "/etc/hostid"]
        .iter()
        .find_map(|path| std::fs::read(path).ok())
        .map(|id| id.trim_ascii().to_vec())
}

/// The secrets file's key: a constant of the launcher's, this computer's identity and the install's
/// own random secret (`account-secrets.key`, 0600). The tokens are never on disk in plain text,
/// and the key is never something every local user can work out (the machine id is readable by
/// all, and some systems have none): it takes the install secret, which only the player can read.
/// The file's mode (0600) is still what keeps other users out; the secret means a copy of the file
/// alone, or one left readable by others while the secret wasn't, can't be read either.
fn file_key(install_secret: &[u8; 32]) -> chacha20poly1305::Key {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(b"horizon-launcher account-secrets v2");
    let id = machine_id().unwrap_or_default();
    hash.update((id.len() as u64).to_le_bytes());
    hash.update(&id);
    hash.update(install_secret);
    hash.finalize()
}

/// Format 1's key, only to read a file sealed before format 2: the constant and the machine id,
/// which anyone on the computer can read (the bare constant where there is none).
fn file_key_v1() -> chacha20poly1305::Key {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(b"horizon-launcher account-secrets v1");
    if let Some(id) = machine_id() {
        hash.update(id);
    }
    hash.finalize()
}

/// A file entry for an account signed out while the keychain was away: the keychain's copy, if any,
/// counts as gone, and goes at the first start it answers.
const SIGNED_OUT: &str = "";

impl SecretStore for FileStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.locked(|| Ok(self.read_snapshot()?.get(key).cloned()))
    }
    fn get_many(&self, keys: &[&str]) -> Vec<Result<Option<String>, String>> {
        if keys.is_empty() {
            return Vec::new();
        }
        match self.locked(|| self.read_snapshot()) {
            Ok(entries) => keys
                .iter()
                .map(|key| Ok(entries.get(*key).cloned()))
                .collect(),
            Err(e) => (0..keys.len()).map(|_| Err(e.clone())).collect(),
        }
    }
    fn any_matching(&self, keys: &[&str], matches: &mut dyn FnMut(&str) -> bool) -> bool {
        if keys.is_empty() {
            return false;
        }
        match self.snapshot() {
            Ok(entries) => keys
                .iter()
                .any(|key| entries.get(*key).is_some_and(|secret| matches(secret))),
            Err(_) => false,
        }
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        self.locked(|| {
            let mut secrets = (*self.read_snapshot()?).clone();
            secrets.insert(key.into(), secret.into());
            self.write(&secrets)
        })
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.locked(|| {
            let secrets = self.read_snapshot()?;
            if !secrets.contains_key(key) {
                return Ok(());
            }
            let mut secrets = (*secrets).clone();
            secrets.remove(key);
            self.write(&secrets)
        })
    }
    fn persistent(&self) -> bool {
        true
    }
    // Serialize the entire renewal on Mac, including the network call between reads and writes.
    fn lock_file(&self) -> Option<PathBuf> {
        Some(self.path.with_file_name("account-session.lock"))
    }
}

/// The Secret Service (GNOME Keyring, KWallet) through oo7, as gpui itself uses it.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub struct SystemStore;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl SystemStore {
    fn keyring() -> Result<oo7::Keyring, String> {
        futures_lite::future::block_on(async {
            // `oo7::Keyring::new` takes `GTK_USE_PORTAL=1` (set by many KDE desktops) for a
            // sandbox, and then keeps the secrets in a file under a key the Secret portal gives
            // per app id. Outside a sandbox that id comes from how the launcher was started (the
            // menu or a terminal), so the file opened in one start and not the next (#3249).
            // Flatpak (`/.flatpak-info`) and Snap (`$SNAP`) keep the portal's file.
            let sandboxed =
                Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some();
            let keyring = if sandboxed {
                oo7::Keyring::new().await.map_err(|e| e.to_string())?
            } else {
                let service = oo7::dbus::Service::new().await.map_err(|e| e.to_string())?;
                oo7::Keyring::DBus(
                    service
                        .default_collection()
                        .await
                        .map_err(|e| e.to_string())?,
                )
            };
            keyring.unlock().await.map_err(|e| e.to_string())?;
            Ok(keyring)
        })
    }
}
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl SecretStore for SystemStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let keyring = Self::keyring()?;
        futures_lite::future::block_on(async {
            let attributes = vec![("service", SERVICE), ("account", key)];
            let items = keyring
                .search_items(&attributes)
                .await
                .map_err(|e| e.to_string())?;
            let Some(item) = items.into_iter().next() else {
                return Ok(None);
            };
            item.unlock().await.map_err(|e| e.to_string())?;
            let secret = item.secret().await.map_err(|e| e.to_string())?;
            Ok(String::from_utf8(secret.to_vec()).ok())
        })
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        let keyring = Self::keyring()?;
        futures_lite::future::block_on(async {
            let attributes = vec![("service", SERVICE), ("account", key)];
            keyring
                .create_item(
                    "Horizon launcher: Minecraft account",
                    &attributes,
                    secret.as_bytes(),
                    true,
                )
                .await
                .map_err(|e| e.to_string())
        })
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        let keyring = Self::keyring()?;
        futures_lite::future::block_on(async {
            let attributes = vec![("service", SERVICE), ("account", key)];
            keyring.delete(&attributes).await.map_err(|e| e.to_string())
        })
    }
    fn persistent(&self) -> bool {
        true
    }
    fn lock_file(&self) -> Option<PathBuf> {
        Some(crate::backend::data_dir().join("account-session.lock"))
    }
}

/// Windows Credential Manager takes at most 2560 bytes of UTF-16 per item. Longer
/// secrets use the account key for the first piece, then `key.1`, `key.2`, ...
#[cfg(target_os = "windows")]
pub struct SystemStore;

/// Bytes of UTF-8 per keychain item: at most twice as many in UTF-16, well under 2560.
#[cfg(any(target_os = "windows", test))]
const PIECE: usize = 1000;

#[cfg(any(target_os = "windows", test))]
fn piece_key(key: &str, n: usize) -> String {
    if n == 0 {
        key.to_string()
    } else {
        format!("{key}.{n}")
    }
}

/// `secret` cut into pieces of at most `PIECE` bytes, on character boundaries.
#[cfg(any(target_os = "windows", test))]
fn split_secret(mut secret: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    while secret.len() > PIECE {
        let mut cut = PIECE;
        while !secret.is_char_boundary(cut) {
            cut -= 1;
        }
        let (head, tail) = secret.split_at(cut);
        pieces.push(head);
        secret = tail;
    }
    pieces.push(secret);
    pieces
}

/// One keychain item per key: what a secret's pieces are kept in.
#[cfg(any(target_os = "windows", test))]
trait Items {
    fn read(&self, key: &str) -> Result<Option<String>, String>;
    fn write(&self, key: &str, piece: &str) -> Result<(), String>;
    /// Removes one item; false when there was none.
    fn remove(&self, key: &str) -> Result<bool, String>;
}

/// Held for the whole of each read, write and removal of a secret, which take several items: a read
/// beside another thread's write would otherwise find some of the old pieces.
#[cfg(any(target_os = "windows", test))]
fn lock_items() -> std::sync::MutexGuard<'static, ()> {
    static ITEMS: Mutex<()> = Mutex::new(());
    ITEMS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(target_os = "windows", test))]
fn get_pieces(items: &dyn Items, key: &str) -> Result<Option<String>, String> {
    let _items = lock_items();
    read_pieces(items, key)
}

#[cfg(any(target_os = "windows", test))]
fn read_pieces(items: &dyn Items, key: &str) -> Result<Option<String>, String> {
    let Some(mut secret) = items.read(key)? else {
        return Ok(None);
    };
    for n in 1.. {
        match items.read(&piece_key(key, n))? {
            Some(piece) => secret.push_str(&piece),
            None => break,
        }
    }
    Ok(Some(secret))
}

#[cfg(any(target_os = "windows", test))]
fn set_pieces(items: &dyn Items, key: &str, secret: &str) -> Result<(), String> {
    let _items = lock_items();
    let before = read_pieces(items, key).ok().flatten();
    let pieces = split_secret(secret);
    for (n, piece) in pieces.iter().enumerate() {
        if let Err(e) = items.write(&piece_key(key, n), piece) {
            // New pieces before old ones read back as no secret at all (the account would be
            // signed out at the next start): the old secret goes back, which fit before.
            if n > 0 {
                let _ = remove_pieces(items, key);
                if let Some(before) = &before {
                    for (n, piece) in split_secret(before).iter().enumerate() {
                        let _ = items.write(&piece_key(key, n), piece);
                    }
                }
            }
            return Err(e);
        }
    }
    // Pieces left over from a longer secret would be read back as part of this one.
    for n in pieces.len().. {
        match items.remove(&piece_key(key, n)) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                // Some leftovers are already gone, some are still there: the old secret goes back
                // whole, as on a refused write above.
                let _ = remove_pieces(items, key);
                if let Some(before) = &before {
                    for (n, piece) in split_secret(before).iter().enumerate() {
                        let _ = items.write(&piece_key(key, n), piece);
                    }
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn delete_pieces(items: &dyn Items, key: &str) -> Result<(), String> {
    let _items = lock_items();
    remove_pieces(items, key)
}

#[cfg(any(target_os = "windows", test))]
fn remove_pieces(items: &dyn Items, key: &str) -> Result<(), String> {
    for n in 0.. {
        if !items.remove(&piece_key(key, n))? {
            break;
        }
    }
    Ok(())
}

/// Credential Manager's error 8 (`ERROR_NOT_ENOUGH_MEMORY`) on a write: not the computer's memory,
/// the player's credential store is full (an undocumented limit of its total size). The Xbox app
/// and the Minecraft Launcher are known to leave hundreds of items there (#4313, #4366).
#[cfg(any(target_os = "windows", test))]
pub const CREDENTIAL_MANAGER_FULL: &str = "Windows Credential Manager is full, so Horizon can't \
     keep your sign-in (Windows error 8; it isn't your computer's memory). Open Credential Manager \
     from the Start menu, go to Windows Credentials and remove entries you no longer use, then sign \
     in again. The Xbox app and the Minecraft Launcher often leave many XblGrts and Xbl| entries \
     there; removing an entry can sign the app that made it out.";

/// What the launcher says for a Windows error code Credential Manager gave when writing an item,
/// when it says more than the code.
#[cfg(any(target_os = "windows", test))]
fn credential_manager_says(code: u32) -> Option<&'static str> {
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    (code == ERROR_NOT_ENOUGH_MEMORY).then_some(CREDENTIAL_MANAGER_FULL)
}

/// The running launcher was replaced by another build. Offer to restart before sign-in.
pub const MACOS_LAUNCHER_RESTART: &str = "The launcher was updated while it was running. Restart the launcher, then sign in with Microsoft again.";

/// Whether a failed sign-in works again only once the launcher is restarted.
pub fn needs_launcher_restart(error: &str) -> bool {
    error == MACOS_LAUNCHER_RESTART
}

fn mac_sign_in_again() -> &'static str {
    crate::i18n::tr("Sign in again because the launcher now saves sign-ins differently on Mac.")
}

/// The keyring crate's error as the player reads it.
#[cfg(target_os = "windows")]
fn keyring_error(e: keyring::Error) -> String {
    if let keyring::Error::PlatformFailure(inner) = &e {
        if let Some(said) = inner
            .downcast_ref::<keyring::windows::Error>()
            .and_then(|code| credential_manager_says(code.0))
        {
            return said.to_string();
        }
    }
    e.to_string()
}

/// The OS keychain's items, under [`SERVICE`].
#[cfg(target_os = "windows")]
struct KeyringItems;

#[cfg(target_os = "windows")]
impl Items for KeyringItems {
    fn read(&self, key: &str) -> Result<Option<String>, String> {
        match keyring::Entry::new(SERVICE, key).and_then(|e| e.get_password()) {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }
    fn write(&self, key: &str, piece: &str) -> Result<(), String> {
        keyring::Entry::new(SERVICE, key)
            .and_then(|e| e.set_password(piece))
            .map_err(keyring_error)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        match keyring::Entry::new(SERVICE, key).and_then(|e| e.delete_credential()) {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(target_os = "windows")]
impl SecretStore for SystemStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        get_pieces(&KeyringItems, key)
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        set_pieces(&KeyringItems, key, secret)
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        delete_pieces(&KeyringItems, key)
    }
    fn persistent(&self) -> bool {
        true
    }
    fn lock_file(&self) -> Option<PathBuf> {
        Some(crate::backend::data_dir().join("account-session.lock"))
    }
}

pub const NO_KEYCHAIN: &str = "No keychain available: you are signed in until the launcher closes, then you will have to sign in again.";

/// What the keychain answered when [`store`] fell back to memory.
static NO_KEYCHAIN_WHY: OnceLock<String> = OnceLock::new();

/// Why sign-ins last only this run, if the store is in memory.
pub fn no_keychain(_accounts: &[Account]) -> Option<String> {
    if store().persistent() {
        return None;
    }
    Some(match NO_KEYCHAIN_WHY.get() {
        Some(why) => format!("{NO_KEYCHAIN} The keychain said: {why}"),
        None => NO_KEYCHAIN.into(),
    })
}

/// What a keychain this run stopped asking answers.
const KEYCHAIN_AWAY: &str =
    "The keychain didn't answer earlier: sign in again to keep this account.";

/// The keychain, with the secrets file for what it can't keep (#5095). Each call asks both, never a
/// choice made once: a launcher that wrote to the file while the keychain was away still finds its
/// secrets after another process handed them to the keychain. Reads take the file's copy first (it
/// is the newer one), writes go to the keychain and to the file only when it refuses.
///
/// The file's lock is never held across a keychain call, which can wait on an unlock prompt: other
/// processes keep reading and writing the file meanwhile. Every write to the keychain holds a lock of
/// its own instead (`account-secrets.keychain.lock`), with what it writes read under it, so a hand-over
/// never puts back a secret another process renewed or signed out since; only keychain writes wait
/// on a prompt, as they would on the keychain itself. A file entry is only removed if it still holds
/// what was read before the keychain call, so another process's newer write stays. And once the
/// keychain refuses, this run stops asking it (no prompt after a dismissed prompt), until another
/// process hands it a secret this run saw in the file. One that hasn't answered yet (a wallet still
/// waiting for its password) is asked again once it has.
pub struct Layered {
    keychain: Box<dyn SecretStore>,
    file: FileStore,
    away: std::sync::atomic::AtomicBool,
    /// What this run saw in the file and didn't hand over itself: put there, read there, or there
    /// when it started. Gone from the file later, the keychain answers again (another process
    /// handed it).
    parked: Mutex<std::collections::HashSet<String>>,
}

impl Layered {
    /// Starts by handing the keychain what the file kept while it was away, one secret at a time,
    /// up to the first it refuses; sign-outs it missed are done there too. The file is read once
    /// under the keychain's lock for the whole batch: one another process renewed or signed out
    /// meanwhile isn't handed over.
    pub fn new(keychain: Box<dyn SecretStore>, file: FileStore) -> Self {
        let layered = Self {
            keychain,
            file,
            away: Default::default(),
            parked: Default::default(),
        };
        let keys: Vec<String> = layered
            .file
            .entries()
            .unwrap_or_default()
            .into_keys()
            .collect();
        // Seen before the hand-over starts: whatever another process hands over meanwhile, this
        // run asks the keychain for it again.
        layered
            .parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(keys.iter().cloned());
        if keys.is_empty() {
            return layered;
        }
        let mut handed = Vec::new();
        // One keychain lock and one file snapshot for the batch: another launcher's renewal or
        // sign-out waits for it, and no key is handed over from a stale read. Settlement happens
        // under the same lock, so no process can write a new sign-out marker with the handed
        // value between the keychain taking the secret and the file settling it.
        let _ = layered.keychain_writes(|| {
            let entries = layered.file.snapshot()?;
            for key in &keys {
                let Some(secret) = entries.get(key) else {
                    continue;
                };
                if storage::kept(secret) {
                    continue;
                }
                let outcome = layered.ask(|keychain| match secret.as_str() {
                    SIGNED_OUT => keychain.delete(key),
                    _ => keychain.set(key, secret),
                });
                match outcome {
                    Ok(()) => handed.push((key.clone(), secret.clone())),
                    Err(_) => break,
                }
            }
            // One full-file read and at most one rewrite for every secret handed over, instead of
            // one per key; a key another process renewed or signed out meanwhile is kept by
            // `settle_many`.
            if !handed.is_empty() {
                let _ = layered.settle_handed(&handed);
            }
            Ok(())
        });
        layered
    }

    /// Settles all keys handed to the keychain in one file operation, updating [`Self::parked`]
    /// for each.
    fn settle_handed(&self, handed: &[(String, String)]) -> Result<(), String> {
        let still = self.file.settle_many(handed)?;
        let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        for (key, still_there) in still {
            if still_there {
                parked.insert(key);
            } else {
                parked.remove(&key);
            }
        }
        Ok(())
    }

    /// Runs `f`, a write to the keychain and what it reads first, holding the keychain's lock.
    fn keychain_writes<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.file.holding("keychain.lock", f)
    }

    fn is_away(&self) -> bool {
        self.away.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Asks the keychain unless it was away; a refusal means it is away for the rest of the run.
    fn ask<T>(
        &self,
        call: impl FnOnce(&dyn SecretStore) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.is_away() {
            return Err(KEYCHAIN_AWAY.into());
        }
        let answer = call(self.keychain.as_ref());
        if matches!(&answer, Err(why) if !self.keychain.still_waiting(why)) {
            self.away.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        answer
    }

    /// Puts `value` in the file for `key`, the keychain being away.
    fn park(&self, key: &str, value: &str) -> Result<(), String> {
        self.file.put(key, value)?;
        self.parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.into());
        Ok(())
    }

    /// The keychain took `key`: the file's copy read before goes, unless another process wrote since.
    /// Still in the file, it stays counted as seen there, so its hand-over by another process is
    /// noticed.
    fn unpark(&self, key: &str, before: Option<String>) -> Result<(), String> {
        let still_there = self.file.settle(key, before.as_deref())?;
        let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        if still_there {
            parked.insert(key.into());
        } else {
            parked.remove(key);
        }
        Ok(())
    }
}

impl Layered {
    /// A key the file no longer has: another process may have handed it to the keychain, which
    /// answers again.
    fn get_from_keychain(&self, key: &str) -> Result<Option<String>, String> {
        if self.is_away()
            && self
                .parked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(key)
        {
            self.away.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        self.ask(|keychain| keychain.get(key))
    }
}

impl SecretStore for Layered {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match self.file.entry(key)? {
            Some(secret) if secret == SIGNED_OUT => Ok(None),
            Some(secret) => {
                self.parked
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key.into());
                Ok(Some(secret))
            }
            None => self.get_from_keychain(key),
        }
    }
    fn get_many(&self, keys: &[&str]) -> Vec<Result<Option<String>, String>> {
        if keys.is_empty() {
            return Vec::new();
        }
        let entries = match self.file.snapshot() {
            Ok(entries) => entries,
            Err(e) => return (0..keys.len()).map(|_| Err(e.clone())).collect(),
        };
        keys.iter()
            .map(|key| match entries.get(*key) {
                Some(secret) if secret == SIGNED_OUT => Ok(None),
                Some(secret) => {
                    self.parked
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((*key).into());
                    Ok(Some(secret.clone()))
                }
                None => self.get_from_keychain(key),
            })
            .collect()
    }
    fn any_matching(&self, keys: &[&str], matches: &mut dyn FnMut(&str) -> bool) -> bool {
        let entries = match self.file.snapshot() {
            Ok(entries) => entries,
            Err(_) => return false,
        };
        for key in keys {
            let secret = match entries.get(*key) {
                Some(secret) if secret == SIGNED_OUT => continue,
                Some(secret) => {
                    self.parked
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert((*key).into());
                    secret.clone()
                }
                None => match self.get_from_keychain(key) {
                    Ok(Some(secret)) => secret,
                    _ => continue,
                },
            };
            if matches(&secret) {
                return true;
            }
        }
        false
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), String> {
        if self.is_away() {
            return self.park(key, secret);
        }
        self.keychain_writes(|| {
            let before = self.file.entry(key)?;
            if before.as_deref().is_some_and(storage::kept) {
                return self.park(key, secret);
            }
            match self.ask(|keychain| keychain.set(key, secret)) {
                Ok(()) => self.unpark(key, before),
                Err(_) => self.park(key, secret),
            }
        })
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        // The keychain may hold a copy: the mark hides it until it can go.
        if self.is_away() {
            return self.park(key, SIGNED_OUT);
        }
        self.keychain_writes(|| {
            let before = self.file.entry(key)?;
            match self.ask(|keychain| keychain.delete(key)) {
                Ok(()) => self.unpark(key, before),
                Err(_) => self.park(key, SIGNED_OUT),
            }
        })
    }
    fn persistent(&self) -> bool {
        true
    }
    #[cfg(target_os = "linux")]
    fn keep_for_game_mode(&self, uuid: &str, keep: bool) -> Result<(), String> {
        self.choose(uuid, keep, &Accounts::path())
    }
    // Both halves of the operation lock belong to the wrapped keychain.
    // All handles to the system keychain still share one process lock.
    fn lock_file(&self) -> Option<PathBuf> {
        self.keychain.lock_file()
    }
    fn operations(&self) -> &Mutex<()> {
        self.keychain.operations()
    }
}

/// The OS keychain if it answers, else why not.
fn keychain_or_why() -> Result<Box<dyn SecretStore>, String> {
    // Unit tests never reach the player's keychain.
    #[cfg(all(
        not(test),
        any(target_os = "linux", target_os = "freebsd", target_os = "windows")
    ))]
    {
        if std::env::var_os("HORIZON_NO_KEYCHAIN").is_some() {
            return Err("HORIZON_NO_KEYCHAIN is set.".into());
        }
        let keychain = Bounded::new(SystemStore, KEYCHAIN_WAIT);
        keychain.get("probe")?;
        Ok(Box::new(keychain))
    }
    #[cfg(not(all(
        not(test),
        any(target_os = "linux", target_os = "freebsd", target_os = "windows")
    )))]
    Err("This system has no keychain.".into())
}

/// Microsoft sign-ins. Linux and FreeBSD: the Secret Service with the secrets file beside it
/// ([`Layered`], #5095). macOS and iOS use only the file. Memory with
/// `HORIZON_NO_KEYCHAIN` (the launcher's own tests) or no keychain on Windows (said in the
/// UI with [`no_keychain`]).
pub fn store() -> &'static dyn SecretStore {
    static STORE: OnceLock<Box<dyn SecretStore>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            #[cfg(all(not(test), any(target_os = "linux", target_os = "freebsd")))]
            if std::env::var_os("HORIZON_NO_KEYCHAIN").is_none() {
                return Box::new(Layered::new(
                    Box::new(Bounded::wallet(
                        SystemStore,
                        KEYCHAIN_WAIT,
                        &WALLET_LATE_ANSWERS,
                    )),
                    FileStore::launcher(),
                ));
            }
            #[cfg(all(not(test), any(target_os = "macos", target_os = "ios")))]
            if std::env::var_os("HORIZON_NO_KEYCHAIN").is_none() {
                return Box::new(FileStore::launcher());
            }
            keychain_or_why().unwrap_or_else(|why| {
                let _ = NO_KEYCHAIN_WHY.set(why);
                Box::<MemoryStore>::default()
            })
        })
        .as_ref()
}

/// Tailscale access token. Linux and FreeBSD keep it out of the fallback file.
/// On macOS and Windows it uses the same store as sign-ins.
pub fn keychain() -> &'static dyn SecretStore {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        static KEYCHAIN: OnceLock<Box<dyn SecretStore>> = OnceLock::new();
        KEYCHAIN
            .get_or_init(|| keychain_or_why().unwrap_or_else(|_| Box::<MemoryStore>::default()))
            .as_ref()
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    store()
}

/// Whether the file holds sign-ins. Sign-out marks and the Tailscale token don't count.
pub fn in_secrets_file() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "linux",
        target_os = "freebsd"
    )) && store().persistent()
        && FileStore::launcher().holds_secrets()
}

// ----- Accounts ------------------------------------------------------------------------------------

/// accounts.json: the signed-in accounts and the one that plays. Never a token.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Accounts {
    pub accounts: Vec<Account>,
    /// The UUID of the account the game starts with; none plays offline.
    pub selected: Option<String>,
    /// Offline names the player keeps, to switch between (`--name`): no account, no skin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offline: Vec<String>,
    /// The offline name that plays when no account is selected; none: the name the game made up
    /// (`horizon-player.txt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_selected: Option<String>,
    /// Each offline name's skin and cape (`skins`), by the name in lowercase.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub looks: std::collections::BTreeMap<String, crate::skins::Look>,
}

/// Who plays, as the quick switch lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Player {
    /// A Microsoft account, by UUID.
    Microsoft(String),
    /// An offline name.
    Offline(String),
    /// Offline as the name the game made up.
    GameName,
}

const OFFLINE_NEEDS_OWNER: &str =
    "Offline names need a Microsoft account that owns Minecraft: Java Edition in the launcher.";

/// The secrets an account keeps in `store`, if it still has them there.
fn secrets_in(store: &dyn SecretStore, uuid: &str) -> Option<Secrets> {
    store
        .get(uuid)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Whether `name` can be an offline name: 3 to 16 letters, digits or `_`, as account names are.
pub fn valid_offline_name(name: &str) -> bool {
    (3..=16).contains(&name.chars().count())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Accounts {
    pub(crate) fn path() -> PathBuf {
        crate::backend::data_dir().join("accounts.json")
    }
    pub fn load() -> Self {
        let accounts = Self::load_from(&Self::path());
        crate::launcher_log::learn(&accounts);
        accounts
    }
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }
    pub(crate) fn load_from(path: &Path) -> Self {
        Self::read_from(path).unwrap_or_default()
    }
    /// The list in `path` (none yet is an empty one), or why it can't be read.
    fn read_from(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
    pub(crate) fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        // A new file renamed over the old one: a crash or a full disk mid-write leaves the old list,
        // not an empty file that reads as no accounts at all. (Horizon-free keeps offline names, so
        // there is no `old_offline` list of theirs to clean up.)
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if let Err(e) = std::fs::write(&tmp, text + "\n").and_then(|()| std::fs::rename(&tmp, path))
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(())
    }
    /// Saves what a launch renewed (names, skins) into `accounts.json` as it is now, under the
    /// accounts' lock: an account signed in or out while the services were asked stays so, where
    /// saving this copy, loaded before, would undo it.
    pub fn save_renewed(&self) -> Result<(), String> {
        self.save_renewed_to(store(), &Self::path())
    }
    pub(crate) fn save_renewed_to(
        &self,
        store: &dyn SecretStore,
        path: &Path,
    ) -> Result<(), String> {
        // Nothing renewed to save (a Play on trusted answers renews no profile): don't wait
        // on the accounts lock another operation holds, and don't rewrite the same list.
        // A changed profile still goes through the lock below and is merged into the list
        // as it is then, so sign-ins and sign-outs meanwhile stay.
        let saved = Self::load_from(path);
        let unchanged = self.accounts.iter().all(|a| {
            saved
                .accounts
                .iter()
                .find(|s| s.uuid == a.uuid)
                .is_none_or(|s| s == a)
        }) && !(saved.selected().is_none()
            && self
                .selected
                .as_ref()
                .is_some_and(|u| saved.accounts.iter().any(|a| &a.uuid == u)));
        if unchanged {
            return Ok(());
        }
        let _operation = session::lock(store)?;
        let mut saved = Self::load_from(path);
        for account in &self.accounts {
            saved.update(account.clone());
        }
        if saved.selected().is_none() {
            saved.selected = self
                .selected
                .clone()
                .filter(|u| saved.accounts.iter().any(|a| &a.uuid == u));
        }
        saved.save_to(path)
    }
    pub fn selected(&self) -> Option<&Account> {
        let uuid = self.selected.as_ref()?;
        self.accounts.iter().find(|a| &a.uuid == uuid)
    }
    /// Find an account by name (any case) or UUID (with or without dashes).
    pub fn find(&self, who: &str) -> Option<&Account> {
        let undashed = who.replace('-', "").to_lowercase();
        self.accounts
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(who) || a.uuid == undashed)
    }
    /// Keep a new or renewed account, its secrets in the store, and select it.
    pub fn add(
        &mut self,
        store: &dyn SecretStore,
        account: Account,
        secrets: &Secrets,
    ) -> Result<(), String> {
        let _operation = session::lock(store)?;
        self.keep_sign_in(store, account, secrets)
    }

    fn keep_sign_in(
        &mut self,
        store: &dyn SecretStore,
        account: Account,
        secrets: &Secrets,
    ) -> Result<(), String> {
        store.set(
            &account.uuid,
            &serde_json::to_string(secrets).map_err(|e| e.to_string())?,
        )?;
        self.selected = Some(account.uuid.clone());
        match self.accounts.iter_mut().find(|a| a.uuid == account.uuid) {
            Some(a) => *a = account,
            None => self.accounts.push(account),
        }
        Ok(())
    }
    /// Whether an account here owned the game at its last check (the keychain's answer, no
    /// request): what Play and offline names need.
    pub fn has_owner(&self, store: &dyn SecretStore) -> bool {
        // The selected account first: it owning the game ends the search after one account's
        // item, without waiting for any other keychain reads.
        let selected = self.selected();
        if let Some(account) = selected {
            if secrets_in(store, &account.uuid).is_some_and(|s| s.owns) {
                return true;
            }
        }
        let rest: Vec<&str> = self
            .accounts
            .iter()
            .filter(|a| Some(*a) != selected)
            .map(|a| a.uuid.as_str())
            .collect();
        if rest.is_empty() {
            return false;
        }
        // The rest from one snapshot where the store can (one file decrypt/parse, no per-account
        // lock), stopping at the first owner and keeping keychain reads lazy: only reached when
        // the selected account doesn't own it.
        let mut owns = |text: &str| serde_json::from_str::<Secrets>(text).is_ok_and(|s| s.owns);
        store.any_matching(&rest, &mut owns)
    }

    /// Who plays now.
    pub fn player(&self) -> Player {
        match (self.selected(), &self.offline_selected) {
            (Some(a), _) => Player::Microsoft(a.uuid.clone()),
            (None, Some(name)) => Player::Offline(name.clone()),
            (None, None) => Player::GameName,
        }
    }

    /// Plays as `who`: an account, an offline name (kept, only beside an account that owns the
    /// game), or the game's own name.
    pub fn play_as(&mut self, store: &dyn SecretStore, who: Player) -> Result<(), String> {
        self.play_as_with(store, who, false)
    }

    /// [`Self::play_as`], where `offline_without_owner` (the window's hidden developer option,
    /// `backend::Settings::dev_offline`) lets an offline name play without an account that owns
    /// the game.
    pub fn play_as_with(
        &mut self,
        store: &dyn SecretStore,
        who: Player,
        offline_without_owner: bool,
    ) -> Result<(), String> {
        match who {
            Player::Microsoft(uuid) => {
                if !self.accounts.iter().any(|a| a.uuid == uuid) {
                    return Err("That account isn't signed in.".into());
                }
                self.selected = Some(uuid);
            }
            Player::Offline(name) => {
                if !offline_without_owner && !self.has_owner(store) {
                    return Err(OFFLINE_NEEDS_OWNER.into());
                }
                let name = self.add_offline(&name)?;
                self.selected = None;
                self.offline_selected = Some(name);
            }
            Player::GameName => {
                self.selected = None;
                self.offline_selected = None;
            }
        }
        Ok(())
    }

    /// Keeps an offline name (once, in any case); returns it as kept.
    fn add_offline(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if !valid_offline_name(name) {
            return Err(format!(
                "{name}: an offline name is 3 to 16 letters, digits or _"
            ));
        }
        if let Some(kept) = self.offline.iter().find(|n| n.eq_ignore_ascii_case(name)) {
            return Ok(kept.clone());
        }
        self.offline.push(name.to_string());
        Ok(name.to_string())
    }

    /// Forgets an offline name: its look and its skin and cape files (`skins`) go with it; if
    /// it was playing, the game's own name plays.
    pub fn remove_offline(&mut self, name: &str, skins_dir: &Path) -> Result<(), String> {
        let before = self.offline.len();
        self.offline.retain(|n| !n.eq_ignore_ascii_case(name));
        self.looks.remove(&name.to_ascii_lowercase());
        if self.offline.len() == before {
            return Err(format!("No offline name {name}."));
        }
        crate::skins::forget(skins_dir, name);
        if self
            .offline_selected
            .as_ref()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            self.offline_selected = None;
        }
        Ok(())
    }

    /// An offline name's look (the default: no skin of its own).
    pub fn look(&self, name: &str) -> crate::skins::Look {
        self.looks
            .get(&name.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the launcher keeps a look under `name`: an offline name's, or the game's own name's
    /// (`skins::GAME_LOOK`, which outlives "New name").
    pub fn keeps_look(&self, name: &str) -> bool {
        name == crate::skins::GAME_LOOK || self.offline.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    /// The key the playing player's look is kept under: an offline name's, or the game's own name's
    /// (`skins::GAME_LOOK`, which outlives "New name"). None while a Microsoft account plays: the
    /// game asks Mojang for its skin.
    pub fn look_key(&self) -> Option<&str> {
        if self.selected().is_some() {
            return None;
        }
        Some(match &self.offline_selected {
            Some(name) => name.as_str(),
            None => crate::skins::GAME_LOOK,
        })
    }

    /// The game's variables for the offline name that plays: its skin and cape.
    pub fn look_env(&self) -> Vec<(&'static str, String)> {
        let dir = crate::skins::dir();
        match self.look_key() {
            Some(key) => crate::skins::env(&dir, key, &self.look(key)),
            None => Vec::new(),
        }
    }

    /// The game's `--name` for this run: the offline name, when one plays.
    pub fn name_arg(&self) -> Option<&str> {
        match self.selected() {
            Some(_) => None,
            None => self.offline_selected.as_deref(),
        }
    }

    /// A renewed profile (its name or skin changed) in place of the old one; who plays stays.
    fn update(&mut self, account: Account) {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.uuid == account.uuid) {
            *a = account;
        }
    }

    /// Sign out: the secrets leave the keychain, the account `accounts.json` as it is once the
    /// accounts' lock is ours, so a sign-in or sign-out made during the wait stays. Returns the
    /// list as saved. Waits for the lock: call off the UI thread.
    pub fn sign_out(store: &dyn SecretStore, uuid: &str) -> Result<Self, String> {
        Self::sign_out_from(store, uuid, &Self::path())
    }
    pub(crate) fn sign_out_from(
        store: &dyn SecretStore,
        uuid: &str,
        path: &Path,
    ) -> Result<Self, String> {
        let _operation = session::lock(store)?;
        // Not `load_from`: a list that can't be read would be saved back as an empty one.
        let mut accounts = Self::read_from(path)?;
        accounts.remove(store, uuid)?;
        accounts.save_to(path)?;
        Ok(accounts)
    }

    /// [`Self::sign_out`]'s change to the list; the caller holds the accounts' lock.
    fn remove(&mut self, store: &dyn SecretStore, uuid: &str) -> Result<(), String> {
        store.delete(uuid)?;
        self.accounts.retain(|a| a.uuid != uuid);
        if self.selected.as_deref() == Some(uuid) {
            // Whom Play would start as ([`launch_for_game`]), so that the window shows them.
            self.selected = self.accounts.first().map(|a| a.uuid.clone());
        }
        Ok(())
    }
}

/// No account in the launcher owns Minecraft: Java Edition: the game must not start.
#[derive(Debug, Default, PartialEq)]
pub struct NoOwner {
    /// Why a sign-in couldn't be read, when the keyring didn't give it (#12179): what is said
    /// instead of the refusal, which would tell a signed-in player to sign in.
    pub keyring: Option<String>,
}
impl std::fmt::Display for NoOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.keyring {
            Some(why) => write!(f, "{why}"),
            None => write!(f, "{NEEDS_OWNER}."),
        }
    }
}

impl NoOwner {
    /// The same refusal for the window, which has Settings rather than a command to name.
    pub fn in_window(&self) -> String {
        use crate::i18n::tr;
        if let Some(why) = &self.keyring {
            return why.clone();
        }
        format!(
            "{}. {}",
            tr(NEEDS_OWNER),
            tr("Open Settings and sign in under Account.")
        )
    }
}

/// The owner gate's pass for one launch.
#[derive(Debug, Default)]
pub struct Launch {
    /// The selected account and its renewed session; none when an offline name plays, or when
    /// its sign-in couldn't be renewed now (`offline` says why).
    pub session: Option<(Account, Secrets)>,
    /// Why the selected account plays without its session this time.
    pub offline: Option<String>,
    /// An account the services said owns the game just now, the selected one first: who the
    /// launcher may download the game for.
    pub owner: Option<(Account, Secrets)>,
    /// A renewed sign-in the keychain refused to keep: it plays now, and may have to sign in
    /// again next time.
    pub unsaved: Option<String>,
    /// The account that plays on its kept ownership answer, not asked now: the launcher asks
    /// again once the game runs.
    pub recheck: Option<String>,
}

/// Renewed sign-ins the keychain refused to keep since the last showing, for
/// the window or the terminal to show once. Accumulated, not replaced: one
/// launch can fail to save several accounts (the selected, then partners).
static UNSAVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What launches since the last showing couldn't save in the keychain, once each.
pub fn take_unsaved() -> Option<String> {
    let mut held = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    (!held.is_empty()).then(|| std::mem::take(&mut *held).join("\n"))
}

/// What the window says (`said`, a launch error for one), and [`take_unsaved`] after it.
pub fn with_unsaved(said: Option<String>) -> Option<String> {
    match (said, take_unsaved()) {
        (Some(said), Some(unsaved)) => Some(format!("{}\n{unsaved}", crate::i18n::tr(&said))),
        (said, unsaved) => said.or(unsaved),
    }
}

fn note_unsaved(said: String) {
    let mut held = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    if !held.contains(&said) {
        held.push(said);
    }
}

fn unsaved_notice(name: &str, error: &str) -> String {
    crate::i18n::trf(
        if cfg!(target_os = "macos") {
            "{account}'s renewed sign-in couldn't be saved in the secrets file ({error}). You may have to sign in again next time."
        } else {
            "{account}'s renewed sign-in couldn't be saved in the keychain ({error}): you may \
         have to sign in again next time."
        },
        &[("account", name), ("error", error)],
    )
}

/// The owner gate: the game starts only while an account in the launcher owns Minecraft: Java
/// Edition. The accounts are asked again, the selected one first, until one owns it; each keeps
/// the answer in the keychain. An account that gets no answer (no network) keeps its last one, so
/// being offline never blocks a player who passed before, while "doesn't own" blocks at once.
/// An answer younger than a day, with a token that needs no renewal, is not asked again
/// ([`Secrets::trusted_at`]): the caller asks once the game runs ([`Launch::recheck`]).
/// The gate waits for another account operation (a renewal in the background) unless the kept
/// answer is trusted at one captured moment ([`Secrets::trusted_at`]: a token needing no renewal
/// and an ownership answer younger than a day); beside it, it asks nothing and saves nothing.
/// The caller saves `accounts` (renewed names and skins).
pub fn launch(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
) -> Result<Launch, NoOwner> {
    launch_inner(ep, client_id, store, accounts, false)
}

/// [`launch`], asking the services now even when a kept answer is trusted: a trusted answer
/// lets Play start, but only a current "owns the game" authorizes downloading Mojang's files
/// (`Launch::owner`), so a download waits for another account operation and asks afresh.
pub fn launch_fresh(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
) -> Result<Launch, NoOwner> {
    launch_inner(ep, client_id, store, accounts, true)
}

fn launch_inner(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
    fresh: bool,
) -> Result<Launch, NoOwner> {
    let selected = accounts.selected.clone();
    let mut order = accounts.accounts.clone();
    order.sort_by_key(|a| Some(&a.uuid) != selected.as_ref());
    let mut pass = Launch::default();
    let mut owned = false;
    let mut unreadable = None;
    for account in order {
        if owned {
            break;
        }
        let plays = Some(&account.uuid) == selected.as_ref();
        let mut operation = session::lock_within(store, Some(Duration::ZERO));
        let busy = |op: &Result<_, String>| matches!(op, Err(e) if e == session::BUSY);
        let read_kept = || store.get(&account.uuid);
        let mut kept = read_kept();
        // One moment decides trust: a later `now()` in the check beside the lock holder must not
        // find the margin crossed and renew unlocked (its rotated refresh token then unsaved).
        let at = now();
        let untrusted = |kept: &Result<Option<String>, String>| {
            !matches!(kept, Ok(Some(text)) if serde_json::from_str::<Secrets>(text)
                .is_ok_and(|s| s.trusted_at(at)))
        };
        if busy(&operation) && (fresh || untrusted(&kept)) {
            // Its token needs the renewal under way (or this gate must ask afresh): wait for
            // it, then read what it saved.
            operation = session::lock(store);
            kept = read_kept();
        }
        // Another operation holds the keychain: what this gate learns isn't saved over its own.
        let beside = busy(&operation);
        let read = match kept {
            // Neither game may fall back to another owner while the selected Mac
            // account awaits sign-in. Downloads (fresh) may still use any owner.
            Ok(None) if cfg!(target_os = "macos") && plays && !fresh && store.persistent() => {
                return Err(NoOwner {
                    keyring: Some(mac_sign_in_again().into()),
                });
            }
            Ok(text) => text.and_then(|s| serde_json::from_str::<Secrets>(&s).ok()),
            Err(why) => {
                // Not "signed out": the keyring didn't say (#12179). With no owner, the refusal
                // says this instead.
                let said = crate::i18n::trf(
                    "Can't read {name}'s sign-in: {why}",
                    &[("name", &account.name), ("why", &why)],
                );
                log_line(format_args!("Horizon: {said}"));
                if plays {
                    pass.offline = Some(said.clone());
                }
                unreadable = Some(said);
                continue;
            }
        };
        let Some(secrets) = read else {
            if plays {
                pass.offline = Some(format!(
                    "{} is no longer signed in on this computer. Sign in again.",
                    account.name
                ));
            }
            continue;
        };
        let before = serde_json::to_string(&secrets).ok();
        let checked = match &operation {
            Ok(_) if fresh => check_with(ep, client_id, &account, secrets, false, &|_| {}),
            Ok(_) => check(ep, client_id, &account, secrets),
            // Beside the lock holder only a trusted answer (above) is used, as kept: asking the
            // services here would run unlocked and its answer could not be saved over theirs.
            Err(_) if beside => Check::Trusted(account.clone(), secrets),
            Err(e) => Check::NoAnswer(e.clone(), secrets),
        };
        let (said, secrets) = match checked {
            Check::Trusted(kept, secrets) => {
                if plays {
                    pass.session = Some((kept.clone(), secrets.clone()));
                    pass.recheck = Some(kept.uuid.clone());
                }
                // Not the download owner: only a current "owns" ([`Check::Owns`]) authorizes
                // downloading Mojang's files; the kept answer only lets Play start.
                (None, secrets)
            }
            Check::Owns(renewed, secrets) => {
                accounts.update(renewed.clone());
                if plays {
                    pass.session = Some((renewed.clone(), secrets.clone()));
                }
                pass.owner = Some((renewed, secrets.clone()));
                (None, secrets)
            }
            Check::DoesNot(secrets) => (Some(DOES_NOT_OWN.to_string()), secrets),
            Check::NoAnswer(e, secrets) => (Some(e), secrets),
        };
        owned = secrets.owns;
        if plays {
            pass.offline = said;
        }
        let after = serde_json::to_string(&secrets).ok();
        if after != before && !beside {
            if let Some(text) = after {
                // The game still starts; the player hears why the next launch may ask again.
                if let Err(e) = store.set(&account.uuid, &text) {
                    let said = unsaved_notice(&account.name, &e.to_string());
                    note_unsaved(said.clone());
                    pass.unsaved = Some(said);
                }
            }
        }
    }
    if owned {
        Ok(pass)
    } else {
        Err(NoOwner {
            keyring: unreadable,
        })
    }
}

/// The owner gate before the game starts. With the window's hidden developer option
/// (`backend::Settings::dev_offline`, `offline_without_owner`) no owner is no refusal: the game
/// starts offline, without a session and without an `owner`. Downloads never come through here:
/// `backend::download_for_owner` asks [`launch`] itself, so the option never downloads the game.
pub fn launch_for_game(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
    offline_without_owner: bool,
) -> Result<Launch, NoOwner> {
    if accounts.selected().is_none() {
        accounts.selected = accounts.accounts.first().map(|a| a.uuid.clone());
    }
    // Horizon-free: no owner is needed to play, so a refused gate plays offline instead.
    let pass = match launch(ep, client_id, store, accounts) {
        Ok(pass) => pass,
        Err(_) if offline_without_owner => return Ok(Launch::default()),
        Err(e) => return Err(e),
    };
    // This pass's verdict first: a session means the services just said the
    // selected account owns it (its save may have failed - the pass already
    // carries that warning), and a DOES_NOT_OWN reason blocks even if the
    // cached copy still says otherwise. Only with no answer from the services
    // does the stored last answer decide, as before.
    let owns = pass.session.is_some()
        || (pass.offline.as_deref() != Some(DOES_NOT_OWN)
            && accounts
                .selected()
                .and_then(|a| secrets_in(store, &a.uuid))
                .is_some_and(|s| s.owns));
    if owns {
        Ok(pass)
    } else if offline_without_owner {
        Ok(Launch::default())
    } else {
        // Why that account can't play (it doesn't own the game, signed out, an unread keyring).
        Err(NoOwner {
            keyring: pass.offline,
        })
    }
}

/// Write a session immediately for tests of the file format and cleanup.
#[cfg(test)]
fn write_session_file(dir: &Path, account: &Account, secrets: &Secrets) -> Result<PathBuf, String> {
    let (path, body) = new_session_file(dir, account, secrets)?;
    write_private(&path, &body).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Prepare a private session folder and return the file's path and contents without writing it.
fn new_session_file(
    dir: &Path,
    account: &Account,
    secrets: &Secrets,
) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // The folder too is this user's only (the files already are).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    // Leftovers of games that never started (refused by the game after two minutes anyway).
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| m.elapsed().is_ok_and(|age| age > Duration::from_secs(120)));
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let mut name = [0u8; 12];
    getrandom::fill(&mut name).map_err(|e| e.to_string())?;
    let path = dir.join(format!(
        "session-{}.json",
        name.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    let body = json!({
        "name": account.name,
        "uuid": account.uuid,
        "access_token": secrets.minecraft_token,
        "user_type": "msa",
        "xuid": secrets.xuid,
    });
    Ok((path, body.to_string()))
}

/// Creates `path` with `body`, readable by this user only.
fn write_private(path: &Path, body: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(path)?, body.as_bytes())
}

/// How long a game takes a session file: it refuses one older than this (the game's
/// `MAX_SESSION_FILE_AGE`), so the launcher deletes it then if it is still there.
const SESSION_FILE_LIFE: Duration = Duration::from_secs(120);

/// The session files this launcher wrote for games it starts, until they are gone: a game
/// deletes each as it reads it; the rest go when the game would refuse them anyway
/// ([`SESSION_FILE_LIFE`], a game that never started or crashed first) or when the launch failed
/// ([`discard_unread_sessions`]). Nothing with a token stays on disk.
static UNREAD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The path and text of the session files for games being prepared. Preparing one (building its
/// mods) can take longer than [`SESSION_FILE_LIFE`], so [`write_sessions`] writes them as it starts.
static UNWRITTEN: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// The session file for a game this launcher prepares (see [`UNWRITTEN`]).
fn launch_session_file(
    dir: &Path,
    account: &Account,
    secrets: &Secrets,
) -> Result<PathBuf, String> {
    let session = new_session_file(dir, account, secrets)?;
    let path = session.0.clone();
    let mut unwritten = UNWRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    unwritten.push(session);
    Ok(path)
}

/// Writes the session files `cmd` was given, just before it starts. After an error it must not:
/// its game would find no session.
pub(crate) fn write_sessions(cmd: &std::process::Command) -> Result<(), String> {
    // By their random names: `HORIZON_ACCOUNT_SESSIONS` holds the paths as JSON.
    let given = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        cmd.get_args()
            .chain(cmd.get_envs().filter_map(|(_, value)| value))
            .any(|word| word.to_string_lossy().contains(&*name))
    };
    let mut unwritten = UNWRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    for (path, body) in unwritten.extract_if(.., |(path, _)| given(path)) {
        write_launch_session_file(path, &body)?;
    }
    Ok(())
}

/// Writes a session file for a game that starts now (see [`UNREAD`]).
fn write_launch_session_file(path: PathBuf, body: &str) -> Result<(), String> {
    let mut unread = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
    if unread.is_empty() {
        // One reaper while files wait; it ends with the list (under its lock, so a file added
        // as it ends starts the next).
        let _ = std::thread::Builder::new()
            .name("Session files".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(5));
                let mut unread = UNREAD.lock().unwrap_or_else(|e| e.into_inner());
                reap(&mut unread, SESSION_FILE_LIFE);
                if unread.is_empty() {
                    return;
                }
            });
    }
    let written = write_private(&path, body).map_err(|e| {
        crate::i18n::trf(
            "Could not write {path}: {error}",
            &[
                ("path", &path.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    });
    // Also when only a part was written.
    unread.push(path);
    written
}

/// Deletes the files of `unread` older than `life` (the game would refuse them) and forgets
/// those gone (read).
fn reap(unread: &mut Vec<PathBuf>, life: Duration) {
    unread.retain(|path| {
        let waiting = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .is_ok_and(|m| m.elapsed().is_ok_and(|age| age <= life));
        if !waiting {
            let _ = std::fs::remove_file(path);
        }
        waiting
    });
}

/// Deletes the session files written for a launch whose game didn't start, or has ended: any it
/// didn't read is left over (a game deletes those it reads).
pub fn discard_unread_sessions() {
    UNWRITTEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let files = std::mem::take(&mut *UNREAD.lock().unwrap_or_else(|e| e.into_inner()));
    for path in files {
        let _ = std::fs::remove_file(path);
    }
}

/// Called under the account-operation lock, after the final profile is known. Rejected or
/// cancelled sign-ins must not save a credential, add another identity, or change selection.
fn accept_sign_in(
    accounts: &mut Accounts,
    store: &dyn SecretStore,
    expected: Option<&Account>,
    account: Account,
    secrets: &Secrets,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(session::Phase),
) -> Result<(), String> {
    if cancelled() {
        return Err("Sign-in cancelled.".into());
    }
    if let Some(expected) = expected {
        if expected.uuid != account.uuid {
            return Err(format!(
                "Signed in as {} instead of {}. Use the Microsoft account for {} and try again.",
                account.name, expected.name, expected.name
            ));
        }
        if accounts.find(&expected.uuid).is_none() {
            return Err("That account was signed out while sign-in was in progress. Add it again to continue.".into());
        }
    }
    let selected = accounts.selected.clone();
    progress(session::Phase::Saving);
    accounts.keep_sign_in(store, account, secrets)?;
    if expected.is_some() {
        accounts.selected = selected;
    }
    Ok(())
}

/// Where a background sign-in is (the window and the MCP server show it).
#[derive(Clone, Debug, PartialEq)]
pub enum SignInState {
    Starting,
    /// Waiting for the player at `verification_uri` with `user_code`.
    Code(DeviceCode),
    Working(session::Phase),
    Done(Result<Account, String>),
}

/// A sign-in on its own thread, from the code to the saved account.
pub struct SignIn {
    state: std::sync::Arc<Mutex<SignInState>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SignIn {
    pub fn start() -> Self {
        Self::start_expected(None)
    }

    /// Restore this exact Minecraft identity without changing who currently plays.
    pub fn start_for(account: Account) -> Self {
        Self::start_expected(Some(account))
    }

    fn start_expected(expected: Option<Account>) -> Self {
        use std::sync::atomic::Ordering;
        let state = std::sync::Arc::new(Mutex::new(SignInState::Starting));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (thread_state, thread_cancel) = (state.clone(), cancel.clone());
        std::thread::spawn(move || {
            let set = |s| *thread_state.lock().unwrap_or_else(|e| e.into_inner()) = s;
            let result = (|| {
                // Before Microsoft's page, not after: the sign-in couldn't be saved.
                if crate::backend::replaced_while_running() {
                    return Err(MACOS_LAUNCHER_RESTART.into());
                }
                let ep = Endpoints::live();
                let client_id = client_id().ok_or(NOT_CONFIGURED)?;
                let code = device_code(&ep, &client_id)?;
                set(SignInState::Code(code.clone()));
                let ms = wait_for_sign_in(&ep, &client_id, &code, &|| {
                    thread_cancel.load(Ordering::Relaxed)
                })?;
                let progress = |phase| set(SignInState::Working(phase));
                let (account, secrets) = finish_sign_in_with_progress(&ep, ms, &progress)?;
                progress(session::Phase::Queued);
                let store = store();
                let _operation = session::lock(store)?;
                let mut accounts = Accounts::load();
                accept_sign_in(
                    &mut accounts,
                    store,
                    expected.as_ref(),
                    account.clone(),
                    &secrets,
                    &|| thread_cancel.load(Ordering::Relaxed),
                    &progress,
                )?;
                progress(session::Phase::Saving);
                accounts.save()?;
                Ok(account)
            })();
            set(SignInState::Done(result));
        });
        Self { state, cancel }
    }
    pub fn state(&self) -> SignInState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn cancel(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What the game about to start gets from the accounts.
#[derive(Debug, Default)]
pub struct GameSession {
    /// The playing account's session (`--session-file`); none: offline.
    pub file: Option<PathBuf>,
    /// Why the account plays offline this time, if it does.
    pub offline: Option<String>,
    /// The other accounts' sessions, for splitscreen players (`account_sessions`).
    pub env: Vec<(&'static str, String)>,
    /// The account that plays on its kept ownership answer ([`Launch::recheck`]): ask again once
    /// the game runs.
    pub recheck: Option<String>,
}

/// The owner gate for the game about to start, then the selected account's session in a file
/// for it, and the other accounts' for its splitscreen players. `offline_without_owner`: see
/// [`launch_for_game`].
pub fn session_for_game(
    game_home: &Path,
    offline_without_owner: bool,
) -> Result<GameSession, NoOwner> {
    let mut accounts = Accounts::load();
    let pass = launch_for_game(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &mut accounts,
        offline_without_owner,
    )?;
    let env = split_sessions(
        game_home,
        &mut accounts,
        pass.session.as_ref().map(|(a, _)| a.uuid.as_str()),
    );
    if let Err(e) = accounts.save_renewed() {
        log_line(format_args!("Horizon: the accounts are not saved: {e}"));
    }
    Ok(session_file(game_home, pass, env))
}

/// [`session_for_game`] for one launch as `who` (`play --account`, a signed-in account): who
/// plays changes for this launch only, so several games can play as several accounts at once
/// (#4952). What the services renewed (tokens, names, skins) is still kept; which account
/// `account select` picked is not touched.
pub fn session_for_game_as(game_home: &Path, who: &Player) -> Result<GameSession, String> {
    let mut accounts = Accounts::load();
    let pass = launch_as(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &mut accounts,
        who,
    );
    if let Err(e) = accounts.save_renewed() {
        log_line(format_args!("Horizon: the accounts are not saved: {e}"));
    }
    let pass = pass?;
    let env = split_sessions(
        game_home,
        &mut accounts,
        pass.session.as_ref().map(|(a, _)| a.uuid.as_str()),
    );
    if let Err(e) = accounts.save_renewed() {
        log_line(format_args!("Horizon: the accounts are not saved: {e}"));
    }
    Ok(session_file(game_home, pass, env))
}

/// The owner gate as `who`, on `accounts`, which keeps its choice of player.
fn launch_as(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
    who: &Player,
) -> Result<Launch, String> {
    let chosen = (
        accounts.selected.clone(),
        accounts.offline_selected.clone(),
        accounts.offline.clone(),
    );
    let pass = accounts
        .play_as(store, who.clone())
        .and_then(|()| launch(ep, client_id, store, accounts).map_err(|e| e.to_string()));
    (
        accounts.selected,
        accounts.offline_selected,
        accounts.offline,
    ) = chosen;
    pass
}

/// The game's session files for a launch that passed the gate.
fn session_file(game_home: &Path, pass: Launch, env: Vec<(&'static str, String)>) -> GameSession {
    let mut out = GameSession {
        env,
        offline: pass.offline,
        recheck: pass.recheck,
        ..GameSession::default()
    };
    if let Some((account, secrets)) = pass.session {
        match launch_session_file(&game_home.join("sessions"), &account, &secrets) {
            Ok(file) => out.file = Some(file),
            Err(e) => out.offline = Some(e),
        }
    }
    out
}

fn split_sessions(
    game_home: &Path,
    accounts: &mut Accounts,
    playing: Option<&str>,
) -> Vec<(&'static str, String)> {
    if splitscreen_on(game_home) {
        // The launch may override the saved player, or play with an offline name.
        let selected = std::mem::replace(&mut accounts.selected, playing.map(str::to_owned));
        let env = account_sessions(
            &Endpoints::live(),
            client_id().as_deref(),
            store(),
            &game_home.join("sessions"),
            accounts,
        );
        accounts.selected = selected;
        env
    } else {
        Vec::new()
    }
}

/// Whether the game's Splitscreen setting is on (`horizon-extras.txt`, `splitscreen:true`): only
/// then do the other accounts' sessions go to it.
fn splitscreen_on(game_home: &Path) -> bool {
    std::fs::read_to_string(game_home.join("horizon-extras.txt"))
        .is_ok_and(|text| text.lines().any(|l| l.trim() == "splitscreen:true"))
}

/// The signed-in accounts but the one that plays, each its session in a file of its own, for
/// the game's splitscreen players to sign in with (`HORIZON_ACCOUNT_SESSIONS`: name, uuid and
/// file each). A token known to own the game and not due goes as it is; otherwise it is renewed
/// and asked about (`check`), and an account that can't be renewed, doesn't own the game or
/// whose token names another profile is left out: the game starts all the same. Nothing with one
/// account.
/// How long Play spends renewing the other accounts' sessions, in all: past it, the rest are
/// offered only with a token that still holds (no request starts; one under way finishes).
const OTHERS_WAIT: Duration = Duration::from_secs(10);

fn account_sessions(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    dir: &Path,
    accounts: &mut Accounts,
) -> Vec<(&'static str, String)> {
    account_sessions_until(
        ep,
        client_id,
        store,
        dir,
        accounts,
        Instant::now() + OTHERS_WAIT,
    )
}

fn account_sessions_until(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    dir: &Path,
    accounts: &mut Accounts,
    deadline: Instant,
) -> Vec<(&'static str, String)> {
    let others: Vec<Account> = accounts
        .accounts
        .iter()
        .filter(|a| Some(&a.uuid) != accounts.selected.as_ref())
        .cloned()
        .collect();
    let mut list = Vec::new();
    for account in others {
        let skipped =
            |reason: &str| json!({ "name": account.name, "uuid": account.uuid, "skipped": reason });
        // Under the account lock, as every renewal is: a refresh token Microsoft rotates here is
        // not lost to another launcher renewing the same account at once. Still busy at the
        // deadline: no request, the token while it holds.
        let operation = session::lock_within(
            store,
            Some(deadline.saturating_duration_since(Instant::now())),
        );
        let Some(secrets) = secrets_in(store, &account.uuid) else {
            list.push(skipped("Sign in again in the launcher."));
            continue;
        };
        let fallback = skipped("Sign in again in the launcher.");
        let before = serde_json::to_string(&secrets).ok();
        let uuid = account.uuid.clone();
        // An account the services sent back to sign-in (a refused refresh, a token now for
        // another profile) is never handed over, whatever its token's time says.
        let holds = |s: &Secrets, margin: u64| {
            s.owns && !s.sign_in_required && s.minecraft_expires_at > now() + margin
        };
        let known = holds(&secrets, RENEW_BEFORE);
        let late = operation.is_err() || Instant::now() >= deadline;
        let partner_name = account.name.clone();
        let (account, secrets) = match known {
            true => (Some(account), secrets),
            // Out of time: its token while it holds, else Sign in again.
            false if late => (holds(&secrets, 60).then_some(account), secrets),
            false => match check(ep, client_id, &account, secrets) {
                Check::Owns(renewed, secrets) | Check::Trusted(renewed, secrets) => {
                    accounts.update(renewed.clone());
                    (Some(renewed), secrets)
                }
                Check::DoesNot(secrets) => (None, secrets),
                Check::NoAnswer(e, secrets) => {
                    log_line(format_args!(
                        "{}'s session for splitscreen: {e}",
                        account.name
                    ));
                    // Its token may still hold (no network): offered only while it does. A token
                    // for another profile is marked sign-in required, so it never is.
                    (holds(&secrets, 60).then_some(account), secrets)
                }
            },
        };
        // A renewed token, or the services' answer, kept for the next launch.
        // A failed keep is said, as `launch` says it for the selected account:
        // the rotated refresh token is otherwise lost, and this partner would
        // silently stop being offered next launch.
        let after = serde_json::to_string(&secrets).ok();
        if let (true, Some(text)) = (after != before, after) {
            if let Err(e) = store.set(&uuid, &text) {
                let said = unsaved_notice(&partner_name, &e.to_string());
                log_line(format_args!("Horizon: {said}"));
                note_unsaved(said);
            }
        }
        drop(operation);
        let Some(account) = account else {
            list.push(if secrets.owns { fallback } else {
                json!({ "name": fallback["name"], "uuid": uuid, "skipped": "This account needs Minecraft: Java Edition ownership confirmed in the launcher." })
            });
            continue;
        };
        match launch_session_file(dir, &account, &secrets) {
            Ok(file) => {
                list.push(json!({ "name": account.name, "uuid": account.uuid, "file": file }))
            }
            Err(_) => list.push(fallback),
        }
    }
    if list.is_empty() {
        return Vec::new();
    }
    vec![(
        "HORIZON_ACCOUNT_SESSIONS",
        serde_json::Value::from(list).to_string(),
    )]
}

/// Who plays the real Minecraft: Java Edition (a Java instance), past the owner gate itself
/// ([`launch`]): the selected account when it owns the game, else one that does. With no answer
/// from the services, an account that owned it plays with its last token. Mojang's game takes the
/// token on its command line, as Mojang's launcher gives it; that command is never logged.
pub fn java_player() -> Result<crate::java_launch::Player, String> {
    let mut accounts = Accounts::load();
    let player = java_player_with(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &mut accounts,
    );
    if let Err(e) = accounts.save_renewed() {
        log_line(format_args!("Horizon: the accounts are not saved: {e}"));
    }
    player
}

fn java_player_with(
    ep: &Endpoints,
    client_id: Option<&str>,
    store: &dyn SecretStore,
    accounts: &mut Accounts,
) -> Result<crate::java_launch::Player, String> {
    let pass = launch(ep, client_id, store, accounts).map_err(|e| e.to_string())?;
    let kept = || {
        let order = accounts.selected().into_iter().chain(&accounts.accounts);
        order
            .into_iter()
            .find_map(|a| Some((a.clone(), secrets_in(store, &a.uuid).filter(|s| s.owns)?)))
    };
    let (account, secrets) = pass
        .session
        .or(pass.owner)
        .or_else(kept)
        .ok_or_else(|| NoOwner::default().to_string())?;
    Ok(crate::java_launch::Player {
        name: account.name,
        uuid: account.uuid,
        token: secrets.minecraft_token,
        xuid: secrets.xuid.unwrap_or_default(),
        offline: false,
    })
}

/// Horizon-free: who plays a Java instance when no Microsoft account in the launcher owns the
/// game (`backend::OFFLINE_PLAY`). The offline name chosen in the launcher plays as itself;
/// otherwise the name the Horizon game made up for this player (`horizon-player.txt`), else
/// `Player`. The UUID is Minecraft's offline UUID for that name and the token is "0", exactly as
/// an offline launcher gives them: singleplayer and offline-mode servers accept it.
pub fn offline_java_player() -> crate::java_launch::Player {
    let name = Accounts::load()
        .offline_selected
        .or_else(crate::backend::game_name)
        .filter(|name| valid_offline_name(name))
        .unwrap_or_else(|| "Player".into());
    offline_player(&name)
}

/// Horizon-free: [`offline_java_player`] as `name`.
fn offline_player(name: &str) -> crate::java_launch::Player {
    crate::java_launch::Player {
        name: name.to_string(),
        uuid: format!("{:032x}", horizon_platform::protocol::offline_uuid(name)),
        token: "0".into(),
        xuid: String::new(),
        offline: true,
    }
}

/// Horizon-free: the made-up owner a download runs as when no account is required
/// (`backend::OFFLINE_PLAY`): named after the player, with no tokens. Nothing uses its secrets;
/// [`crate::backend::download_for`] asks only for the owner's name.
pub fn offline_download_owner() -> (Account, Secrets) {
    let player = offline_java_player();
    (
        Account {
            uuid: player.uuid,
            name: player.name,
            skin: None,
            cape: None,
        },
        Secrets {
            refresh_token: String::new(),
            sign_in_required: false,
            minecraft_token: String::new(),
            minecraft_expires_at: 0,
            xuid: None,
            owns: false,
            owns_checked_at: 0,
        },
    )
}

#[cfg(test)]
mod tests;
