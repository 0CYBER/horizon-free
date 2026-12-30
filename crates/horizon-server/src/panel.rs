//! The web panel (docs/server.md, section 6): one page embedded in the binary, served by the supervisor on
//! `[panel] bind` (127.0.0.1:8130 by default; a tailnet address to reach it from the owner's devices). It
//! uses the control API's routes with a browser session instead of the token.
//!
//! - **Login.** `horizon-server panel` asks the API for a link with a one-time code, good for 10 minutes;
//!   opening it swaps the code for a session the page keeps for its tab (`sessionStorage`, which a browser
//!   keeps per origin, port included) and sends in the `X-Horizon-Session` header. There is no cookie, so only
//!   the panel's own page ever holds or sends the session. Anyone who can read the server
//!   folder's token can make a link, and no one else can. A session ends on sign-out, after 12 hours unused, 7 days
//!   after sign-in, or when the supervisor stops.
//! - **Rebinding and CSRF.** The `Host` header must name the panel's own address (`localhost` too on
//!   loopback, a MagicDNS name on a tailnet, any IP address when bound to every interface). Every POST needs the `X-Horizon: 1` header, which a page from
//!   another site can't send without the browser asking first.
//! - **The page** loads nothing from elsewhere (a strict Content-Security-Policy) and can't be framed.

use crate::{
    api::{self, Shared},
    http::{self, Request, Response},
};
use std::{
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

/// The header that carries the session on every request the page makes.
const SESSION_HEADER: &str = "x-horizon-session";
/// How long a login link works.
const LINK_LIFE: Duration = Duration::from_secs(600);
/// Failed logins allowed per minute before the panel refuses them for a while.
pub(crate) const FAILURES_PER_MINUTE: usize = 10;
const SESSIONS: usize = 32;
/// A session unused this long ends: an open page polls every second, so this ends closed tabs and asleep machines.
const SESSION_IDLE: Duration = Duration::from_secs(12 * 60 * 60);
/// A session ends this long after sign-in however much it is used: an open tab needs a new link once a week.
const SESSION_LIFE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const PAGE: &str = include_str!("../panel/index.html");
const SCRIPT: &str = include_str!("../panel/panel.js");
const STYLE: &str = include_str!("../panel/panel.css");

/// The fonts and the mark the page uses, from horizon-theme (Geist and Bricolage Grotesque, SIL OFL).
const ASSETS: [(&str, &str, &[u8]); 6] = [
    (
        "/mark.png",
        "image/png",
        include_bytes!("../../horizon-theme/icons/horizon-64.png"),
    ),
    (
        "/fonts/Geist-Regular.ttf",
        "font/ttf",
        include_bytes!("../../horizon-theme/fonts/Geist-Regular.ttf"),
    ),
    (
        "/fonts/Geist-Medium.ttf",
        "font/ttf",
        include_bytes!("../../horizon-theme/fonts/Geist-Medium.ttf"),
    ),
    (
        "/fonts/Geist-SemiBold.ttf",
        "font/ttf",
        include_bytes!("../../horizon-theme/fonts/Geist-SemiBold.ttf"),
    ),
    (
        "/fonts/GeistMono-Regular.ttf",
        "font/ttf",
        include_bytes!("../../horizon-theme/fonts/GeistMono-Regular.ttf"),
    ),
    (
        "/fonts/BricolageGrotesqueHeading-SemiBold.ttf",
        "font/ttf",
        include_bytes!("../../horizon-theme/fonts/BricolageGrotesqueHeading-SemiBold.ttf"),
    ),
];

/// A file built into the binary, written after the head.
fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    let mut response = Response::text(200, content_type, "")
        .with("Content-Length", body.len().to_string())
        .with("Cache-Control", "public, max-age=86400");
    response.stream = Some(Box::new(move |stream| {
        let _ = std::io::Write::write_all(stream, body);
    }));
    response
}

/// A signed-in browser tab: its token, when it signed in and when it last made a request.
struct Session {
    token: String,
    signed_in: Instant,
    used: Instant,
}

impl Session {
    fn live(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.used) < SESSION_IDLE
            && now.saturating_duration_since(self.signed_in) < SESSION_LIFE
    }
}

/// The panel's address, its pending login codes and its sessions.
#[derive(Default)]
pub struct Auth {
    address: Option<SocketAddr>,
    codes: Vec<(String, Instant)>,
    sessions: VecDeque<Session>,
    failures: VecDeque<Instant>,
}

impl Auth {
    /// A one-time login link; `None` when the panel is off.
    pub fn login_link(&mut self) -> Option<String> {
        let address = self.address?;
        self.codes.retain(|(_, at)| at.elapsed() < LINK_LIFE);
        let code = api::random_token();
        self.codes.push((code.clone(), Instant::now()));
        Some(format!("http://{}/login?code={code}", reachable(address)))
    }

    /// Swaps a login code for a new session.
    fn redeem(&mut self, code: &str) -> Result<String, Response> {
        self.failures
            .retain(|at| at.elapsed() < Duration::from_secs(60));
        self.codes.retain(|(_, at)| at.elapsed() < LINK_LIFE);
        let Some(i) = self
            .codes
            .iter()
            .position(|(c, _)| api::same_token(c, code))
        else {
            // Only wrong codes are slowed: a stranger's guesses must not lock the owner's real
            // link out (a code is 256 random bits, so the limit only spares the log).
            if self.failures.len() >= FAILURES_PER_MINUTE {
                return Err(page_error(
                    429,
                    "Too many failed logins: wait a minute, then open a new link.",
                ));
            }
            self.failures.push_back(Instant::now());
            return Err(page_error(
                403,
                "This login link was used already or has expired. Run `horizon-server panel` for a new one.",
            ));
        };
        self.codes.remove(i);
        Ok(self.open_session(Instant::now()))
    }

    /// A new session signed in at `now`; expired ones go first, so they never push out a live one.
    fn open_session(&mut self, now: Instant) -> String {
        self.sessions.retain(|s| s.live(now));
        if self.sessions.len() == SESSIONS {
            self.sessions.pop_front();
        }
        let token = api::random_token();
        self.sessions.push_back(Session {
            token: token.clone(),
            signed_in: now,
            used: now,
        });
        token
    }

    /// Whether `token` is a live session at `now`; using it restarts its idle time, never its life.
    fn use_session(&mut self, token: &str, now: Instant) -> bool {
        self.sessions.retain(|s| s.live(now));
        match self
            .sessions
            .iter_mut()
            .find(|s| api::same_token(&s.token, token))
        {
            Some(session) => {
                session.used = now;
                true
            }
            None => false,
        }
    }

    fn signed_in(&mut self, request: &Request) -> bool {
        request
            .header(SESSION_HEADER)
            .is_some_and(|s| self.use_session(s, Instant::now()))
    }

    fn sign_out(&mut self, request: &Request) {
        if let Some(s) = request.header(SESSION_HEADER) {
            self.sessions.retain(|t| !api::same_token(&t.token, s));
        }
    }
}

/// An address a browser can open for `address`: itself, or for every interface (`0.0.0.0`, `::`) this computer's
/// address on its network (the source of its default route), and loopback when it has none.
fn reachable(address: SocketAddr) -> SocketAddr {
    if !address.ip().is_unspecified() {
        return address;
    }
    let (any, probe, loopback): (IpAddr, SocketAddr, IpAddr) = if address.is_ipv4() {
        (
            Ipv4Addr::UNSPECIFIED.into(),
            (Ipv4Addr::new(192, 0, 2, 1), 9).into(),
            Ipv4Addr::LOCALHOST.into(),
        )
    } else {
        (
            Ipv6Addr::UNSPECIFIED.into(),
            (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9).into(),
            Ipv6Addr::LOCALHOST.into(),
        )
    };
    // Connecting a UDP socket only picks the route; it sends nothing.
    let ip = UdpSocket::bind((any, 0))
        .and_then(|socket| socket.connect(probe).and_then(|()| socket.local_addr()))
        .map(|local| local.ip())
        .ok()
        .filter(|ip| !ip.is_unspecified())
        .unwrap_or(loopback);
    SocketAddr::new(ip, address.port())
}

fn page_error(status: u16, message: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Horizon server</title>\
         <link rel=stylesheet href=/panel.css><main class=message><p>{}</p></main>",
        message
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    );
    Response::text(status, "text/html; charset=utf-8", body)
}

/// The `Host` header names the panel (or the control API) itself: its address, `localhost` on loopback, or a tailnet name
/// (a MagicDNS short name or `*.ts.net`, with or without the port when `tailscale serve` passes it on). Bound to every
/// interface (`0.0.0.0` or `::`), any IP address with the bind's port names it too: a rebound DNS name is never an IP.
pub fn host_allowed(host: &str, address: SocketAddr) -> bool {
    if host == address.to_string() {
        return true;
    }
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !name.ends_with(']') || name.starts_with('[') => (name, Some(port)),
        _ => (host, None),
    };
    let same_port = port == Some(&address.port().to_string());
    let any_interface = address.ip().is_unspecified();
    if (address.ip().is_loopback() || any_interface)
        && name.eq_ignore_ascii_case("localhost")
        && same_port
    {
        return true;
    }
    if any_interface && same_port && host.parse::<SocketAddr>().is_ok() {
        return true;
    }
    let tailnet_name = name.to_ascii_lowercase().ends_with(".ts.net")
        || (!name.is_empty()
            && !name.contains('.')
            && !name.contains('[')
            && !name.eq_ignore_ascii_case("localhost"));
    tailnet_name
        && (same_port || port.is_none())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// A loopback listener may also serve a tailnet or a reverse proxy. Keep
/// permission decisions on the listener's own origin. Proxies that rewrite
/// Host and strip all forwarding information must not expose this route.
fn local_review(request: &Request, address: SocketAddr) -> bool {
    if !address.ip().is_loopback() {
        return false;
    }
    let mut host = None;
    for (name, value) in &request.headers {
        let name = name.to_ascii_lowercase();
        if matches!(name.as_str(), "forwarded" | "via" | "x-real-ip")
            || name.starts_with("x-forwarded-")
            || name.starts_with("tailscale-")
        {
            return false;
        }
        if name == "host" && host.replace(value.as_str()).is_some() {
            return false;
        }
    }
    host.is_some_and(|h| {
        h == address.to_string() || h.eq_ignore_ascii_case(&format!("localhost:{}", address.port()))
    })
}

fn secure(response: Response) -> Response {
    response
        .with(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        )
        .with("X-Content-Type-Options", "nosniff")
        .with("X-Frame-Options", "DENY")
        .with("Referrer-Policy", "no-referrer")
}

fn handle(shared: &Arc<Shared>, address: SocketAddr, request: &Request) -> Response {
    if !request
        .header("host")
        .is_some_and(|h| host_allowed(h, address))
    {
        return Response::error(403, "wrong Host");
    }
    let method = request.method.as_str();
    let path = request.path.as_str();
    match (method, path) {
        ("GET", "/") => return Response::text(200, "text/html; charset=utf-8", PAGE),
        ("GET", "/panel.js") => {
            return Response::text(200, "text/javascript; charset=utf-8", SCRIPT);
        }
        ("GET", "/panel.css") => return Response::text(200, "text/css; charset=utf-8", STYLE),
        ("GET", _) if let Some((_, kind, body)) = ASSETS.iter().find(|(p, _, _)| *p == path) => {
            return asset(kind, body);
        }
        ("GET", "/login") => {
            let code = &request.param("code").unwrap_or_default();
            return match shared.panel.lock().unwrap().redeem(code) {
                // The page itself, carrying the new session for panel.js to keep (never cached).
                Ok(session) => Response::text(
                    200,
                    "text/html; charset=utf-8",
                    PAGE.replacen(
                        "<head>",
                        &format!("<head>\n<meta name=\"horizon-session\" content=\"{session}\">"),
                        1,
                    ),
                ),
                Err(response) => response,
            };
        }
        _ => {}
    }
    if method != "GET" && request.header("x-horizon") != Some("1") {
        return Response::error(403, "missing the X-Horizon header");
    }
    if (method, path) == ("POST", "/logout") {
        shared.panel.lock().unwrap().sign_out(request);
        return Response::json(200, &serde_json::json!({ "ok": true }));
    }
    if !path.starts_with("/api/v1/") {
        return Response::error(404, "no such page");
    }
    if !shared.panel.lock().unwrap().signed_in(request) {
        return Response::error(
            401,
            "sign in with a link from `horizon-server panel` on the server",
        );
    }
    if path == "/api/v1/panel/login" {
        return Response::error(403, "login links come from `horizon-server panel` only");
    }
    // A normal panel login or API token never authorizes a host permission.
    // Keep review keys off network-facing HTTP connections.
    if path == "/api/v1/panel/mod-permissions" {
        if method != "POST" || !local_review(request, address) || request.body.len() > 1024 {
            return Response::error(403, "Use the loopback panel or the host terminal");
        }
        return match crate::permissions::panel(&shared.dir, &request.body) {
            Ok(value) => Response::json(200, &value),
            Err(e) => Response::error(403, &e),
        };
    }
    api::route(shared, request)
}

#[must_use]
pub struct Panel {
    shared: Arc<Shared>,
    _listener: http::Listener,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.shared.panel.lock().unwrap().address = None;
    }
}

/// Starts the panel on `address`.
pub fn start(shared: Arc<Shared>, address: SocketAddr) -> Result<Panel, String> {
    let listener = TcpListener::bind(address).map_err(|e| e.to_string())?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let served = shared.clone();
    let listener = http::serve(listener, move |request| {
        secure(handle(&served, address, request))
    })
    .map_err(|e| e.to_string())?;
    shared.panel.lock().unwrap().address = Some(address);
    Ok(Panel {
        shared,
        _listener: listener,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// docs/server.md section 6: a login link's code is "good for 10 minutes", and wrong codes are counted
    /// over a minute ("after 10 failed logins in a minute, logins are refused for a while").
    #[test]
    fn a_login_code_lasts_ten_minutes_and_failures_count_for_one() {
        let ago = |seconds| {
            Instant::now()
                .checked_sub(Duration::from_secs(seconds))
                .unwrap()
        };
        let status = |r: Result<String, Response>| r.map_err(|e| e.status);
        let mut auth = Auth {
            address: Some("127.0.0.1:8130".parse().unwrap()),
            ..Auth::default()
        };
        // A code a second short of ten minutes old still signs in; one a second past does not.
        auth.codes.push(("fresh".into(), ago(599)));
        auth.codes.push(("stale".into(), ago(601)));
        assert!(auth.redeem("fresh").is_ok());
        assert_eq!(status(auth.redeem("stale")), Err(403));
        // Ten failures in the last minute refuse the eleventh try with 429, even a wrong one...
        auth.failures = (0..FAILURES_PER_MINUTE).map(|_| ago(59)).collect();
        assert_eq!(status(auth.redeem("nope")), Err(429));
        // ...and failures older than a minute no longer count.
        auth.failures = (0..FAILURES_PER_MINUTE).map(|_| ago(61)).collect();
        assert_eq!(status(auth.redeem("nope")), Err(403));
    }

    /// docs/server.md section 6: a session ends "after 12 hours unused or 7 days after sign-in".
    #[test]
    fn a_session_unused_for_twelve_hours_ends() {
        let t0 = Instant::now();
        let mut auth = Auth::default();
        let token = auth.open_session(t0);
        let other = auth.open_session(t0);
        assert!(auth.use_session(&token, t0 + SESSION_IDLE - Duration::from_secs(1)));
        // The other one was never used again: twelve hours on, it is gone, and pruned.
        assert!(!auth.use_session(&other, t0 + SESSION_IDLE));
        assert_eq!(auth.sessions.len(), 1);
    }

    #[test]
    fn a_session_ends_seven_days_after_sign_in_however_much_it_is_used() {
        let t0 = Instant::now();
        let mut auth = Auth::default();
        let token = auth.open_session(t0);
        // Used every hour for a week, it lives until the seventh day and no longer.
        let hour = Duration::from_secs(3600);
        let mut now = t0;
        while now + hour < t0 + SESSION_LIFE {
            now += hour;
            assert!(auth.use_session(&token, now));
        }
        assert!(!auth.use_session(&token, t0 + SESSION_LIFE));
        assert!(auth.sessions.is_empty());
    }

    #[test]
    fn using_a_session_restarts_its_idle_time() {
        let t0 = Instant::now();
        let eleven_hours = Duration::from_secs(11 * 3600);
        let mut auth = Auth::default();
        let token = auth.open_session(t0);
        // Two uses eleven hours apart keep it alive 22 hours on, past one idle window from sign-in...
        assert!(auth.use_session(&token, t0 + eleven_hours));
        assert!(auth.use_session(&token, t0 + 2 * eleven_hours));
        // ...but a full idle window after the last use ends it.
        assert!(!auth.use_session(&token, t0 + 2 * eleven_hours + SESSION_IDLE));
    }

    #[test]
    fn web_approval_is_separate_from_the_api_and_a_signed_in_panel() {
        let shared = Shared::with_install(std::path::Path::new("."), None);
        let address: SocketAddr = "127.0.0.1:8130".parse().unwrap();
        let mut request = Request {
            method: "POST".into(),
            path: "/api/v1/panel/mod-permissions".into(),
            query: String::new(),
            headers: vec![
                ("Host".into(), address.to_string()),
                ("X-Horizon".into(), "1".into()),
            ],
            body: br#"{"action":"allow","id":"audit"}"#.to_vec(),
        };
        // Even an authenticated API user cannot invoke this route. A panel session
        // still needs a distinct review key, and only on a loopback-bound panel.
        assert_eq!(api::route(&shared, &request).status, 404);
        assert_eq!(handle(&shared, address, &request).status, 401);
        let session = shared.panel.lock().unwrap().open_session(Instant::now());
        request.headers.push((SESSION_HEADER.into(), session));
        assert_eq!(handle(&shared, address, &request).status, 403);
        let remote: SocketAddr = "192.0.2.1:8130".parse().unwrap();
        request.headers[0].1 = remote.to_string();
        request.body = br#"{"action":"review","key":"unused"}"#.to_vec();
        assert_eq!(handle(&shared, remote, &request).status, 403);
        request.headers[0].1 = address.to_string();
        request.method = "PATCH".into();
        request.path = "/api/v1/config".into();
        request.body = br#"{"changes":{"mod_http.audit.hosts":"web.example.org"}}"#.to_vec();
        assert_eq!(api::route(&shared, &request).status, 403);
        assert_eq!(handle(&shared, address, &request).status, 403);
    }

    #[test]
    fn only_direct_loopback_requests_reach_mod_review() {
        let shared = Shared::with_install(std::path::Path::new("."), None);
        let session = shared.panel.lock().unwrap().open_session(Instant::now());
        let local: SocketAddr = "127.0.0.1:8130".parse().unwrap();
        let mut request = Request {
            method: "POST".into(),
            path: "/api/v1/panel/mod-permissions".into(),
            query: String::new(),
            headers: vec![
                ("Host".into(), local.to_string()),
                ("X-Horizon".into(), "1".into()),
                (SESSION_HEADER.into(), session),
            ],
            // Only a local request should reach the review body parser.
            body: Vec::new(),
        };
        let reached_review = |address, request: &Request| {
            let response = handle(&shared, address, request);
            assert_eq!(response.status, 403);
            response.body.contains("Invalid review request")
        };
        assert!(reached_review(local, &request));
        let v6: SocketAddr = "[::1]:8130".parse().unwrap();
        request.headers[0].1 = v6.to_string();
        assert!(reached_review(v6, &request));
        for host in ["localhost:8131", "panel", "panel.tail1234.ts.net:8130"] {
            request.headers[0].1 = host.into();
            assert!(!reached_review(local, &request), "{host}");
        }
        request.headers[0].1 = "LocalHost:8130".into();
        assert!(reached_review(local, &request));
        for name in [
            "hOsT",
            "Forwarded",
            "X-Forwarded-For",
            "x-forwarded-host",
            "Via",
            "Tailscale-User-Login",
        ] {
            request.headers.push((name.into(), "panel".into()));
            assert!(!reached_review(local, &request), "{name}");
            request.headers.pop();
        }
        // The ordinary panel still accepts proxied tailnet traffic.
        request.method = "GET".into();
        request.path = "/".into();
        request.headers[0].1 = "panel.tail1234.ts.net".into();
        request
            .headers
            .push(("Forwarded".into(), "for=panel".into()));
        assert_eq!(handle(&shared, local, &request).status, 200);
    }

    #[test]
    fn hosts() {
        let local: SocketAddr = "127.0.0.1:8130".parse().unwrap();
        assert!(host_allowed("127.0.0.1:8130", local));
        assert!(host_allowed("localhost:8130", local));
        assert!(!host_allowed("localhost:8131", local));
        assert!(!host_allowed("evil.example:8130", local));
        assert!(!host_allowed("127.0.0.1.nip.io:8130", local));
        let tailnet: SocketAddr = "100.100.1.2:8130".parse().unwrap();
        assert!(host_allowed("100.100.1.2:8130", tailnet));
        assert!(host_allowed("myserver:8130", tailnet));
        assert!(host_allowed("myserver.tail1234.ts.net", tailnet));
        assert!(!host_allowed("localhost:8130", tailnet));
        assert!(!host_allowed("evil.example", tailnet));
        let v6: SocketAddr = "[::1]:8130".parse().unwrap();
        assert!(host_allowed("[::1]:8130", v6));
        assert!(!host_allowed("[::2]:8130", v6));
        // Bound to every interface (#12039): any IP address on the bind's port, never a DNS name.
        let lan: SocketAddr = "0.0.0.0:8130".parse().unwrap();
        assert!(host_allowed("192.168.1.20:8130", lan));
        assert!(host_allowed("127.0.0.1:8130", lan));
        assert!(host_allowed("localhost:8130", lan));
        assert!(!host_allowed("192.168.1.20:8131", lan));
        assert!(!host_allowed("192.168.1.20", lan));
        assert!(!host_allowed("evil.example:8130", lan));
        assert!(!host_allowed("192.168.1.20.nip.io:8130", lan));
        let lan6: SocketAddr = "[::]:8130".parse().unwrap();
        assert!(host_allowed("[fd00::20]:8130", lan6));
        assert!(host_allowed("192.168.1.20:8130", lan6));
        assert!(!host_allowed("[fd00::20]:8131", lan6));
        assert!(!host_allowed("evil.example:8130", lan6));
    }

    #[test]
    #[ignore = "daily"]
    fn login_links_name_an_address_a_browser_can_open() {
        let tailnet: SocketAddr = "100.100.1.2:8130".parse().unwrap();
        assert_eq!(reachable(tailnet), tailnet);
        for bind in ["0.0.0.0:8130", "[::]:8130"] {
            let bind: SocketAddr = bind.parse().unwrap();
            let link = reachable(bind);
            assert!(!link.ip().is_unspecified(), "{link}");
            assert_eq!(link.port(), 8130);
            assert_eq!(link.is_ipv4(), bind.is_ipv4());
            // The link it prints passes the panel's own Host check.
            assert!(host_allowed(&link.to_string(), bind), "{link}");
        }
        let mut auth = Auth {
            address: Some("0.0.0.0:8130".parse().unwrap()),
            ..Auth::default()
        };
        let url = auth.login_link().unwrap();
        assert!(!url.starts_with("http://0.0.0.0:"), "{url}");
    }

    /// One raw request to the panel; the status line, the headers and the body.
    fn send(address: SocketAddr, text: &str) -> (String, String) {
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }

    /// The session a login page hands to panel.js.
    fn handed_session(body: &str) -> Option<String> {
        let rest = body
            .split_once("<meta name=\"horizon-session\" content=\"")?
            .1;
        Some(rest.split_once('"')?.0.to_owned())
    }

    #[test]
    #[ignore = "daily"]
    fn sign_in_with_a_link() {
        let dir = std::env::temp_dir().join(format!("horizon-server-panel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        let shared = Shared::new(&dir);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let _panel = start(shared.clone(), address).unwrap();
        let host = format!("Host: {address}\r\n");
        let get = |path: &str, extra: &str| {
            send(
                address,
                &format!("GET {path} HTTP/1.1\r\n{host}{extra}Connection: close\r\n\r\n"),
            )
        };
        // The page itself is public; the API is not.
        let (head, body) = get("/", "");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Security-Policy"));
        assert!(body.contains("panel.js"));
        assert_eq!(handed_session(&body), None);
        assert!(get("/api/v1/status", "").0.starts_with("HTTP/1.1 401"));
        let rebound = send(
            address,
            "GET / HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
        );
        assert!(rebound.0.starts_with("HTTP/1.1 403"));
        // A link works once.
        let url = shared.panel.lock().unwrap().login_link().unwrap();
        let path = url.split_once(&address.to_string()).unwrap().1.to_owned();
        let (head, body) = get(&path, "");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let session = handed_session(&body).unwrap();
        assert!(get(&path, "").0.starts_with("HTTP/1.1 403"));
        let with_session = format!("X-Horizon-Session: {session}\r\n");
        let (head, body) = get("/api/v1/status", &with_session);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(body.contains("\"phase\":\"starting\""));
        // Changes need the header a foreign page can't send.
        let post = |extra: &str| {
            send(
                address,
                &format!(
                    "POST /api/v1/restart HTTP/1.1\r\n{host}{with_session}{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            )
            .0
        };
        assert!(post("").starts_with("HTTP/1.1 403"));
        assert!(!shared.restart.load(std::sync::atomic::Ordering::SeqCst));
        assert!(post("X-Horizon: 1\r\n").starts_with("HTTP/1.1 200"));
        assert!(shared.restart.load(std::sync::atomic::Ordering::SeqCst));
        // Login links come only from the token API.
        assert!(
            send(
                address,
                &format!(
                    "POST /api/v1/panel/login HTTP/1.1\r\n{host}{with_session}X-Horizon: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            )
            .0
            .starts_with("HTTP/1.1 403")
        );
        // Wrong codes are counted (the used link above was one), then refused for a while.
        for _ in 1..FAILURES_PER_MINUTE {
            assert!(get("/login?code=nope", "").0.starts_with("HTTP/1.1 403"));
        }
        assert!(get("/login?code=nope", "").0.starts_with("HTTP/1.1 429"));
        // A real link still signs in while the wrong ones are refused.
        let url = shared.panel.lock().unwrap().login_link().unwrap();
        let path = url.split_once(&address.to_string()).unwrap().1.to_owned();
        assert!(get(&path, "").0.starts_with("HTTP/1.1 200"));
        assert!(get("/login?code=nope", "").0.starts_with("HTTP/1.1 429"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn a_request_with_only_the_cookie_is_refused() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-panel-session-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        let shared = Shared::new(&dir);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let _panel = start(shared.clone(), address).unwrap();
        let request = |method: &str, path: &str, extra: &str| {
            send(
                address,
                &format!(
                    "{method} {path} HTTP/1.1\r\nHost: {address}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
                ),
            )
        };
        let url = shared.panel.lock().unwrap().login_link().unwrap();
        let path = url.split_once(&address.to_string()).unwrap().1.to_owned();
        let (head, body) = request("GET", &path, "");
        // Signing in sets no cookie: the session comes in the page, for panel.js to send itself.
        assert!(!head.to_ascii_lowercase().contains("set-cookie"), "{head}");
        let session = handed_session(&body).unwrap();
        let restarted = || shared.restart.load(std::sync::atomic::Ordering::SeqCst);
        // The session as a cookie authorises nothing, reads or changes.
        let cookie = format!("Cookie: horizon_panel={session}\r\nX-Horizon: 1\r\n");
        assert!(
            request("GET", "/api/v1/status", &cookie)
                .0
                .starts_with("HTTP/1.1 401")
        );
        assert!(
            request("POST", "/api/v1/restart", &cookie)
                .0
                .starts_with("HTTP/1.1 401")
        );
        assert!(!restarted());
        // The session in its header does.
        let header = format!("X-Horizon-Session: {session}\r\nX-Horizon: 1\r\n");
        let (head, _) = request("POST", "/api/v1/restart", &header);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(restarted());
        // Signing out ends it on the server.
        assert!(
            request("POST", "/logout", &header)
                .0
                .starts_with("HTTP/1.1 200")
        );
        assert!(
            request("GET", "/api/v1/status", &header)
                .0
                .starts_with("HTTP/1.1 401")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
