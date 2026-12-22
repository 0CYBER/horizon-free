//! The agents port-pack's downloads go through: the jars of an imported modpack come from the same
//! places as everything else, so they take the same proxy — and leave the same hosts alone.
//!
//! The launcher hands its own setting over (`set_proxy`, from `proxy.rs`); a run of the
//! `horizon-port-pack` command reads `HTTPS_PROXY`, `HTTP_PROXY` and `ALL_PROXY` instead (`env_for`),
//! taking the one that matches the address's scheme the way the launcher does. Either way a host in
//! `NO_PROXY`, or on this computer, is reached directly: a host that only answers without the proxy
//! would otherwise fail here while the launcher's own downloads worked.
//!
//! Which hosts those are is decided here and nowhere else. The launcher asks `direct`, `env_for`,
//! `host_of`, `scheme_of` and `parse` for its own traffic, and keeps its agents here too
//! (`keep`), so the two agree whatever the player set — and there is one copy of the rules to
//! change when they need it.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use ureq::rustls;

/// What the launcher set, when it did.
static PROXY: Mutex<Option<String>> = Mutex::new(None);

/// Agents kept for reuse, named by the part that asked and the proxy they use: a fresh `Agent`
/// starts a new connection pool, so building one per request costs a handshake per file.
static KEPT: Mutex<Option<HashMap<String, ureq::Agent>>> = Mutex::new(None);

static TLS_CONFIG: Mutex<Option<Arc<rustls::ClientConfig>>> = Mutex::new(None);
static CONFIG_VERSION: AtomicU64 = AtomicU64::new(0);

pub fn set_tls_config(config: Option<Arc<rustls::ClientConfig>>) {
    *lock(&TLS_CONFIG) = config;
    CONFIG_VERSION.fetch_add(1, Ordering::Relaxed);
    *lock(&KEPT) = None;
}

/// The proxy to use from now on: the launcher's setting, or None to fall back to the environment.
/// The agents built so far are dropped when it changes, since they hold the address it replaces.
pub fn set_proxy(spec: Option<String>) {
    let spec = spec.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let mut proxy = lock(&PROXY);
    if *proxy == spec {
        return;
    }
    *proxy = spec;
    drop(proxy);
    *lock(&KEPT) = None;
}

/// The proxy address `url` is fetched through: what the launcher set, else the environment's for
/// its scheme, unless `url` is a host that must be reached directly.
pub fn spec_for(url: &str) -> Option<String> {
    if direct(url) {
        return None;
    }
    lock(&PROXY)
        .clone()
        .or_else(|| env_for(scheme_of(url).unwrap_or("https")))
}

/// An agent for downloading `url`: through the proxy when one is set, unless `url` is a host that
/// must be reached directly. Only sets `timeout_read` (no whole-request timeout) so large archive
/// downloads (such as SDK mirrors) are not aborted mid-transfer.
pub fn agent(url: &str) -> ureq::Agent {
    keep("port-pack", spec_for(url).as_deref(), |proxy| {
        configure_builder(
            ureq::AgentBuilder::new().timeout_read(std::time::Duration::from_secs(30)),
            proxy,
        )
        .build()
    })
}

/// An agent for short metadata/checksum lookups (Modrinth API, `.sha1` sidecars): bounds both
/// per-read stalls and overall request time so slow-drip responses cannot hang verification.
pub(crate) fn lookup_agent(url: &str) -> ureq::Agent {
    keep("port-pack-lookup", spec_for(url).as_deref(), |proxy| {
        configure_builder(
            ureq::AgentBuilder::new()
                .timeout_read(std::time::Duration::from_secs(30))
                .timeout(std::time::Duration::from_secs(60)),
            proxy,
        )
        .build()
    })
}

/// Only transport and host failures can leave a jar unchecked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    Unavailable(String),
    Failed(String),
}

impl From<FetchError> for String {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Unavailable(reason) | FetchError::Failed(reason) => reason,
        }
    }
}

/// GET from allowed HTTPS hosts, validating every redirect before contacting it.
pub(crate) fn get_from_hosts(
    url: &str,
    hosts: &[&str],
) -> Result<Option<ureq::Response>, FetchError> {
    follow(url, hosts, |address| {
        let agent = keep(
            "port-pack-no-redirect",
            spec_for(address).as_deref(),
            |proxy| {
                configure_builder(
                    ureq::AgentBuilder::new()
                        .timeout_read(std::time::Duration::from_secs(30))
                        .timeout(crate::fetch::MAX_TRANSFER)
                        .redirects(0),
                    proxy,
                )
                .build()
            },
        );
        match agent
            .get(address)
            .set("User-Agent", crate::modrinth::AGENT)
            .call()
        {
            Ok(response) => Ok(Some(response)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(FetchError::Unavailable(format!("{address}: {error}"))),
        }
    })
}

fn follow(
    url: &str,
    hosts: &[&str],
    mut request: impl FnMut(&str) -> Result<Option<ureq::Response>, FetchError>,
) -> Result<Option<ureq::Response>, FetchError> {
    let mut current = checked_url(url, hosts).map_err(FetchError::Failed)?;
    for _ in 0..=5 {
        let Some(response) = request(current.as_str())? else {
            return Ok(None);
        };
        if !(300..400).contains(&response.status()) {
            return Ok(Some(response));
        }
        let location = response
            .header("Location")
            .ok_or_else(|| FetchError::Failed("Redirect without Location".into()))?;
        let next = current
            .join(location)
            .map_err(|e| FetchError::Failed(e.to_string()))?;
        current = checked_url(next.as_str(), hosts).map_err(FetchError::Failed)?;
    }
    Err(FetchError::Failed("Too many redirects".into()))
}

#[cfg(test)]
mod redirect_tests {
    use super::*;
    #[test]
    fn checks_each_redirect_before_requesting_it() {
        let mut seen = Vec::new();
        let result = follow("https://cdn.modrinth.com/a", &["cdn.modrinth.com"], |url| {
            seen.push(url.to_owned());
            let raw = if seen.len() == 1 {
                "HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\n"
            } else {
                "HTTP/1.1 302 Found\r\nLocation: https://evil.example/steal\r\n\r\n"
            };
            Ok(Some(raw.parse().unwrap()))
        });
        assert!(result.is_err());
        assert_eq!(
            seen,
            ["https://cdn.modrinth.com/a", "https://cdn.modrinth.com/b"]
        );
        let mut seen = Vec::new();
        let result = follow("https://github.com/a", &["github.com", "release-assets.githubusercontent.com"], |url| {
            seen.push(url.to_owned());
            let raw = if seen.len() == 1 {
                "HTTP/1.1 302 Found\r\nLocation: https://release-assets.githubusercontent.com/file\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
            };
            Ok(Some(raw.parse().unwrap()))
        }).unwrap();
        assert!(result.is_some());
        assert_eq!(seen.len(), 2);
        for url in [
            "http://cdn.modrinth.com/a",
            "https://cdn.modrinth.com.evil/a",
            "https://user@cdn.modrinth.com/a",
            "https://cdn.modrinth.com:444/a",
        ] {
            assert!(checked_url(url, &["cdn.modrinth.com"]).is_err());
        }
        let mut count = 0;
        assert!(
            follow("https://cdn.modrinth.com/a", &["cdn.modrinth.com"], |_| {
                count += 1;
                Ok(Some(
                    "HTTP/1.1 302 Found\r\nLocation: /a\r\n\r\n"
                        .parse()
                        .unwrap(),
                ))
            })
            .is_err()
        );
        assert_eq!(count, 6);
        assert!(
            follow("https://cdn.modrinth.com/a", &["cdn.modrinth.com"], |_| Ok(
                None
            ))
            .unwrap()
            .is_none()
        );
        assert!(
            follow(
                "https://cdn.modrinth.com/a",
                &["cdn.modrinth.com"],
                |_| Err(FetchError::Unavailable("network failure".into()))
            )
            .is_err()
        );
    }
}

fn checked_url(address: &str, hosts: &[&str]) -> Result<url::Url, String> {
    let url = url::Url::parse(address).map_err(|e| e.to_string())?;
    if url.scheme() != "https"
        || !url.host_str().is_some_and(|host| hosts.contains(&host))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Refused download URL outside allowed HTTPS hosts".into());
    }
    Ok(url)
}

/// Applies the shared TLS configuration and proxy to a `ureq::AgentBuilder`.
/// This ensures all agents use the same trust rules and routing.
pub fn configure_builder(
    mut builder: ureq::AgentBuilder,
    proxy: Option<ureq::Proxy>,
) -> ureq::AgentBuilder {
    if let Some(p) = proxy {
        builder = builder.proxy(p);
    }
    if let Some(config) = lock(&TLS_CONFIG).as_ref() {
        builder = builder.tls_config(config.clone());
    }
    builder
}

/// The agent `url` is fetched with, built by `build` and then kept for the next request that names
/// the same `slot` and proxy: a fresh `Agent` starts a new connection pool, so building one per
/// request is a handshake per file, and a modpack's jars are fetched one after another.
pub fn keep(
    slot: &str,
    spec: Option<&str>,
    build: impl FnOnce(Option<ureq::Proxy>) -> ureq::Agent,
) -> ureq::Agent {
    let proxy = spec.and_then(parse);
    // An address that isn't a proxy is used as none, and remembered as none.
    let key = format!(
        "{slot} {} v{}",
        if proxy.is_some() {
            spec.unwrap_or_default()
        } else {
            ""
        },
        CONFIG_VERSION.load(Ordering::Relaxed)
    );
    if let Some(agent) = lock(&KEPT).as_ref().and_then(|kept| kept.get(&key)) {
        return agent.clone();
    }
    let agent = build(proxy);
    lock(&KEPT)
        .get_or_insert_with(HashMap::new)
        .insert(key, agent.clone());
    agent
}

/// What is said when the proxy setting can't be used: neither the setting (it can hold a password
/// or a query) nor ureq's error, which can quote it.
const REJECTED: &str = concat!(
    "The proxy setting (the launcher's, or HTTPS_PROXY, HTTP_PROXY or ALL_PROXY) can't be used ",
    "and is ignored: downloads go without a proxy."
);

/// `spec` as a proxy, when it is one. An address that can't be used is said once: a download left
/// to go direct would otherwise fail with nothing pointing at the proxy.
pub fn parse(spec: &str) -> Option<ureq::Proxy> {
    // `socks5h` is curl's name for SOCKS5 with the proxy resolving host names. `ureq` has only the
    // name `socks5`, which already sends it host names to resolve.
    let address = match spec.strip_prefix("socks5h://") {
        Some(rest) => format!("socks5://{rest}"),
        None => spec.to_owned(),
    };
    match (refusal(&address), ureq::Proxy::new(&address)) {
        (None, Ok(proxy)) => Some(proxy),
        (why, _) => {
            say(why.unwrap_or(REJECTED));
            None
        }
    }
}

/// What is said of a proxy address with an IPv6 host: `ureq` splits the address at its colons,
/// so `[::1]:3128` would become the host `[`.
pub const IPV6_UNSUPPORTED: &str =
    "IPv6 proxy addresses aren't supported; use a host name or an IPv4 address.";

/// Why a proxy address is refused before `ureq` reads it, if it is. What is taken is an allowlist:
///
/// ```text
/// [scheme "://"] [userinfo "@"] host [":" port] ["/"]
/// host = letters, digits, "-", "." and "_", not starting or ending with "-" or "."
/// port = 1 to 5 digits, 1..=65535
/// ```
///
/// `ureq` keeps whatever else follows the host in the host it resolves, so a lookup's error would
/// quote it, and it reads everything before the last `@` as credentials. So there is no `/` but
/// one trailing, no `?`, `#`, `\`, white space or control character, and the host starts at the
/// last `@`: a password can hold `@` and `%`, but none of those. The scheme is left to `ureq`.
fn refusal(address: &str) -> Option<&'static str> {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#', '\\'])
        || rest.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Some(REJECTED);
    }
    let authority = rest
        .rsplit_once('@')
        .map_or(rest, |(_, authority)| authority);
    if authority.starts_with('[') {
        return Some(IPV6_UNSUPPORTED);
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host_ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        && !host.starts_with(['-', '.'])
        && !host.ends_with(['-', '.']);
    let port_ok = port.is_none_or(|port| {
        (1..=5).contains(&port.len())
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|n| (1..=65535).contains(&n))
    });
    (!(host_ok && port_ok)).then_some(REJECTED)
}

/// Whether `url` is reached without the proxy: a local address, or a host `NO_PROXY` names. The
/// launcher asks this of its own requests, so both reach the same hosts directly. The host is
/// read with the URL parser the HTTP clients use, not a raw-string split: the two disagree on a
/// backslash in the authority and on non-canonical loopback spellings (`http://2130706433/`,
/// `http://0x7f000001/`, `http://localhost./`, an expanded IPv6 loopback all parse to a loopback
/// host), and classifying by the string while fetching by the parse would send a plain-http
/// loopback address to the proxy — or read a remote one as local.
pub fn direct(url: &str) -> bool {
    if let Ok(parsed) = url::Url::parse(url) {
        return parsed
            .host_str()
            .is_some_and(|host| local(host) || excluded(host, &no_proxy()));
    }
    host_of(url).is_some_and(|host| local(host) || excluded(host, &no_proxy()))
}

/// `HTTPS_PROXY` (`HTTP_PROXY` for an http address), then `ALL_PROXY`, in the upper-case spelling
/// first and the lower-case one after, as the tools that write them do.
pub fn env_for(scheme: &str) -> Option<String> {
    let names: &[&str] = if scheme.eq_ignore_ascii_case("http") {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    };
    names.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    })
}

/// `NO_PROXY`'s list: the hosts reached directly whatever the proxy is.
fn no_proxy() -> String {
    ["NO_PROXY", "no_proxy"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .unwrap_or_default()
}

/// The host part of a URL (`https://user@host:port/path` is `host`).
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split(['/', '?', '#']).next()?;
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    Some(match rest.rfind(':') {
        // A port follows the last colon; an IPv6 literal keeps the colons inside its brackets.
        Some(at) if !rest[at..].contains(']') => &rest[..at],
        _ => rest,
    })
}

/// `https` in `https://…`, or None for anything that isn't an absolute address.
pub fn scheme_of(url: &str) -> Option<&str> {
    url.split_once("://").map(|(scheme, _)| scheme)
}

/// Whether `host` is this computer: the game's own API and a server on the same machine.
fn local(host: &str) -> bool {
    let host = bare(host);
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || host == "0.0.0.0"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        || is_loopback_v4(&host)
}

/// A dotted IPv4 address in `127.0.0.0/8`; a DNS name that merely starts with `127.` is not one.
fn is_loopback_v4(host: &str) -> bool {
    host.starts_with("127.")
        && host
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `host` is in `NO_PROXY`: `*`, `host`, `.domain`, `*.domain` and `host:port` entries.
fn excluded(host: &str, no_proxy: &str) -> bool {
    let host = bare(host);
    no_proxy
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .any(|entry| {
            if entry == "*" {
                return true;
            }
            let entry = entry.trim_start_matches('*').trim_start_matches('.');
            // A port follows the last colon of a bracketed entry, or of a host with no colon
            // before it; an unbracketed IPv6 literal keeps its colons.
            let entry = match entry.rfind(':') {
                Some(at)
                    if !entry[at..].contains(']')
                        && (entry[..at].ends_with(']') || !entry[..at].contains(':')) =>
                {
                    &entry[..at]
                }
                _ => entry,
            };
            let entry = bare(entry);
            !entry.is_empty() && (host == entry || host.ends_with(&format!(".{entry}")))
        })
}

/// A host without the brackets an IPv6 literal wears, a trailing dot, lower case.
fn bare(host: &str) -> String {
    host.trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Said once, however many downloads follow: a wrong address is one thing to report, not one
/// report per file.
fn say(what: &str) {
    use std::io::Write as _;
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        // A failed write is ignored: `eprintln!` would panic when stderr is closed, and the
        // download still has to go on without the proxy.
        let _ = writeln!(warnings(), "{what}");
    }
}

/// Where warnings go: stderr. A test run captures `eprint!`, not writes to stderr, so only the
/// child run that reads them (`a_rejected_proxy_setting_is_never_printed`) writes there.
fn warnings() -> Box<dyn std::io::Write> {
    #[cfg(test)]
    if std::env::var_os(tests::CHILD).is_none() {
        return Box::new(std::io::sink());
    }
    Box::new(std::io::stderr())
}

/// The lock, even after a thread panicked while holding it: an address lost to a panic is worse
/// than an old one kept.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the tests below share, since the address and the agents are one of each for the whole
    /// process: they take it in turn.
    fn alone() -> MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        lock(&TURN)
    }

    #[test]
    fn a_proxy_the_launcher_sets_is_trimmed_and_kept() {
        let _turn = alone();
        set_proxy(Some("  http://127.0.0.1:7890  ".into()));
        assert_eq!(
            PROXY.lock().unwrap().as_deref(),
            Some("http://127.0.0.1:7890")
        );
        set_proxy(Some("   ".into()));
        assert!(PROXY.lock().unwrap().is_none());
    }

    /// An address on this computer is reached directly whatever `NO_PROXY` says: what an import
    /// needs when the launcher's own requests to it go direct.
    #[test]
    fn a_local_address_is_reached_directly() {
        assert!(direct("http://127.0.0.1:8130/api/v1/status"));
        assert!(direct("http://localhost/api/v1/status"));
        assert!(direct("https://[::1]:25565/"));
        // Non-canonical spellings of the same loopback hosts parse to them, so they are
        // reached directly too — never sent to a proxy in plain http.
        assert!(direct("http://localhost./api/v1/status"));
        assert!(direct("http://2130706433/api/v1/status"));
        assert!(direct("http://0x7f000001/api/v1/status"));
        assert!(direct("http://[0:0:0:0:0:0:0:1]:25565/"));
        // A backslash ends the authority for the clients' parser: this connects to the
        // first host, not the loopback name after the `\@`.
        assert!(!direct("http://remote.example\\@127.0.0.1/x.jar"));
        assert!(!direct("http://remote.example\\@localhost/x.jar"));
    }

    #[test]
    fn a_host_is_read_out_of_the_address() {
        assert_eq!(
            host_of("https://cdn.modrinth.com/v2/x.jar"),
            Some("cdn.modrinth.com")
        );
        assert_eq!(
            host_of("https://user:pass@piston-meta.mojang.com:8443/a"),
            Some("piston-meta.mojang.com")
        );
        assert_eq!(
            host_of("http://127.0.0.1:8130/api/v1/status"),
            Some("127.0.0.1")
        );
        assert_eq!(host_of("https://[::1]:25565/"), Some("[::1]"));
        assert_eq!(host_of("https://example.com?x=1"), Some("example.com"));
        assert_eq!(host_of("https://example.com#top"), Some("example.com"));
    }

    #[test]
    fn only_absolute_addresses_have_a_scheme() {
        assert_eq!(scheme_of("https://a.b"), Some("https"));
        assert_eq!(scheme_of("http://a.b"), Some("http"));
        assert_eq!(scheme_of("a.b/c"), None);
    }

    #[test]
    fn this_computer_is_never_proxied() {
        for host in [
            "localhost",
            "LOCALHOST",
            "localhost.",
            "[::1]",
            "::1",
            "[0:0:0:0:0:0:0:1]",
            "127.0.0.1",
            "127.1.2.3",
        ] {
            assert!(local(host), "{host}");
        }
        for host in [
            "playhorizon.dev",
            "api.minecraftservices.com",
            "10.0.0.1",
            "127.example.com",
            "127.0.0.1.example.com",
        ] {
            assert!(!local(host), "{host}");
        }
    }

    /// What an import with `NO_PROXY=modrinth.com` needs: the launcher's own requests to it go
    /// direct, so the jars fetched for it must too.
    #[test]
    fn no_proxy_lists_hosts_and_their_subdomains() {
        assert!(excluded("anything.at.all", "*"));
        assert!(excluded("cdn.modrinth.com", "modrinth.com"));
        assert!(excluded("api.modrinth.com", "modrinth.com"));
        assert!(excluded("piston-meta.mojang.com", "mojang.com"));
        assert!(excluded(
            "wiki.corp.example",
            " .corp.example , other.host "
        ));
        assert!(excluded("github.com", "github.com:443"));
        assert!(!excluded("notmodrinth.com", "modrinth.com"));
        assert!(!excluded("modrinth.com", " .corp.example , mojang.com "));
        assert!(!excluded("edge.forgecdn.net", "modrinth.com"));
        assert!(!excluded("modrinth.com", ""));
    }

    /// A bare IPv6 entry keeps its colons: cut at the last one it would never match the host in
    /// its brackets, and the download would go through the proxy after all.
    #[test]
    fn no_proxy_keeps_a_bare_ipv6_entry_whole() {
        assert!(excluded("[2001:db8::1]", "2001:db8::1"));
        assert!(excluded("[2001:db8::1]", "[2001:db8::1]"));
        assert!(excluded("[2001:db8::1]", "[2001:db8::1]:8080"));
        assert!(!excluded("[2001:db8::1]", "2001:db8::2"));
    }

    #[test]
    fn an_address_that_cant_be_used_becomes_no_proxy() {
        assert!(parse("http://127.0.0.1:7890").is_some());
        assert!(parse("127.0.0.1:7890").is_some());
        assert!(parse("socks5://127.0.0.1:7891").is_some());
        assert!(parse("socks3://127.0.0.1:7890").is_none());
    }

    #[test]
    fn a_proxy_address_with_a_path_or_query_is_refused() {
        for spec in [
            "http://proxy.local:3128/?code=SECRET",
            "http://proxy.local?code=SECRET",
            "http://proxy.local:3128/path",
            "http://proxy.local:3128#SECRET",
            "socks5h://u:p@proxy.local:1080/x",
            // An `@` past the host, which a split at the last `@` would read as credentials.
            "http://proxy.local:3128/a@evil.example:1",
            "http://proxy.local:3128?x=a@evil.example:1",
            "http://proxy.local:3128#a@evil.example:1",
            // A password with `/`, `?` or `#` can't be told apart from a path, query or fragment.
            "http://u:p/a?b#c@proxy.local:3128",
            "http://proxy.local:3128//",
        ] {
            assert_eq!(refusal(spec), Some(REJECTED), "{spec}");
            assert!(parse(spec).is_none(), "{spec}");
        }
        for spec in [
            "http://proxy.local:3128/",
            "http://user:p@ss@proxy.local:3128",
            "socks5h://proxy.local:1080",
        ] {
            assert!(parse(spec).is_some(), "{spec}");
        }
    }

    #[test]
    fn only_a_host_and_a_port_are_taken_after_the_credentials() {
        for spec in [
            // A percent-encoded suffix, which `ureq` would resolve as part of the host.
            "http://proxy.local%3Fcode%3DSECRET:3128",
            // A backslash, which URL parsers read as a `/`, before an `@`.
            "http://proxy.local:3128\\a@evil.example:1",
            "http://",
            "http://proxy local:3128",
            "http://proxy.local:3128:1",
            "http://::1",
            "http://proxy.local:0",
            "http://proxy.local:70000",
            "http://proxy.local:http",
            "http://proxy.local:",
            "http://-proxy.local:3128",
            "http://proxy.local.:3128",
            "http://proxy.local:3128\t",
        ] {
            assert_eq!(refusal(spec), Some(REJECTED), "{spec:?}");
            assert!(parse(spec).is_none(), "{spec:?}");
        }
        for spec in [
            "http://user:p@ss@proxy.local:3128",
            "http://user:p%40ss@proxy.local:3128",
            "socks5://proxy_1.corp:1080/",
            "http://127.0.0.1:7890",
            "127.0.0.1:7890",
            "http://proxy.local:65535",
        ] {
            assert_eq!(refusal(spec), None, "{spec}");
            assert!(parse(spec).is_some(), "{spec}");
        }
    }

    /// A refused address never becomes a `ureq` proxy, so no download error can quote it.
    #[test]
    fn a_refused_proxy_never_reaches_a_download_agent() {
        let _turn = alone();
        let spec = "http://proxy.local%3Fcode%3DSECRET:3128";
        keep("refused-proxy-test", Some(spec), |proxy| {
            assert!(proxy.is_none());
            ureq::AgentBuilder::new().build()
        });
    }

    #[test]
    fn an_ipv6_proxy_address_is_refused() {
        for spec in [
            "http://[::1]:3128",
            "http://[::1]:3128/",
            "socks5://u:p@[2001:db8::1]:1080",
        ] {
            assert_eq!(refusal(spec), Some(IPV6_UNSUPPORTED), "{spec}");
            assert!(parse(spec).is_none(), "{spec}");
        }
    }

    /// Set in the child run of the test below: it parses the setting there, where nothing else
    /// has printed the once-only warning yet. Only that run writes warnings to stderr.
    pub(super) const CHILD: &str = "HORIZON_NET_REJECTED_PROXY_CHILD";

    #[test]
    #[ignore = "daily"]
    fn a_rejected_proxy_setting_is_never_printed() {
        if std::env::var_os(CHILD).is_some() {
            // `ureq` takes these; the warning is for the percent-encoded host and the query.
            assert!(parse("http://proxy.invalid%3Fcode%3DSECRET:3128").is_none());
            assert!(parse("http://user:SECRET@proxy.invalid:1080/?code=SECRET").is_none());
            assert!(parse("socks3://user:SECRET@proxy.invalid:1080/?code=SECRET").is_none());
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "net::tests::a_rejected_proxy_setting_is_never_printed",
                "--include-ignored",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
        assert!(said.contains("can't be used and is ignored"), "{said}");
        assert!(
            !said.contains("SECRET") && !said.contains("proxy.invalid"),
            "{said}"
        );
    }

    /// A stand-in SOCKS5 proxy: answers one request itself and returns the host it was asked for.
    fn socks5_proxy() -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut greeting = [0; 2];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting[0], 5);
            let mut methods = vec![0; greeting[1].into()];
            stream.read_exact(&mut methods).unwrap();
            stream.write_all(&[5, 0]).unwrap();
            let mut request = [0; 5];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request[..4], [5, 1, 0, 3], "a CONNECT to a host name");
            let mut host = vec![0; request[4].into()];
            stream.read_exact(&mut host).unwrap();
            let mut target_port = [0; 2];
            stream.read_exact(&mut target_port).unwrap();
            stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            let mut http = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while http.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            String::from_utf8(host).unwrap()
        });
        (port, server)
    }

    /// `.invalid` never resolves here (RFC 2606), so the answer can only have come through the
    /// proxy, which is handed the name to resolve.
    #[test]
    #[ignore = "daily"]
    fn a_request_goes_through_a_socks_proxy() {
        for scheme in ["socks5", "socks5h"] {
            let (port, server) = socks5_proxy();
            let proxy = parse(&format!("{scheme}://127.0.0.1:{port}")).unwrap();
            let agent = ureq::AgentBuilder::new().proxy(proxy).build();
            let answer = agent.get("http://horizon.invalid/a.jar").call().unwrap();
            assert_eq!(answer.into_string().unwrap(), "ok", "{scheme}");
            assert_eq!(server.join().unwrap(), "horizon.invalid", "{scheme}");
        }
    }

    /// The agent a second request gets is the one the first built: one connection pool, not one
    /// handshake per jar.
    #[test]
    fn an_agent_is_kept_for_the_next_request() {
        let _turn = alone();
        set_proxy(None);
        let mut built = 0;
        for _ in 0..3 {
            keep("kept", None, |_| {
                built += 1;
                ureq::AgentBuilder::new().build()
            });
        }
        assert_eq!(built, 1, "three requests, one agent");
        // Another address is another agent, and a new setting drops the ones before it.
        keep("kept", Some("http://127.0.0.1:7890"), |proxy| {
            assert!(proxy.is_some());
            built += 1;
            ureq::AgentBuilder::new().build()
        });
        assert_eq!(built, 2, "a second address needs a second agent");
        set_proxy(Some("http://127.0.0.1:7891".into()));
        keep("kept", Some("http://127.0.0.1:7891"), |_| {
            built += 1;
            ureq::AgentBuilder::new().build()
        });
        assert_eq!(built, 3, "a new setting drops the agents kept before it");
        set_proxy(None);
    }
}
