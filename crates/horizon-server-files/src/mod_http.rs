//! The shared `[mod_http]` server settings: which hosts a mod may reach with `http_get`, per mod id.
//! Read by the supervisor (it keeps and checks the section) and by the game (it enforces it).
//!
//! ```toml
//! [mod_http.audit_mod]
//! hosts = ["api.example.com", "status.example.com:8443"]
//! local_hosts = ["nas.lan:8080"]  # optional: names that may resolve to a local address
//! max_body_kib = 512        # optional, 1 to 8192 (default 1024)
//! timeout_seconds = 10      # optional, 1 to 30 (default 10)
//! ```
//!
//! Nothing is allowed by default: a mod with no table, or with both `hosts` and `local_hosts` empty, reaches nothing.
//! A name in `hosts` must resolve to public addresses only ([`is_public`]); a local service needs its literal address
//! in `hosts`, or its name in `local_hosts`. `local_hosts` is a grant of its own: a name listed there is reached, at
//! its port, at whatever addresses its DNS returns, local or public, so the admin trusts that name's DNS.
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The most a response body may hold, whatever the table says: 8 MiB.
pub const HARD_MAX_BODY_KIB: u32 = 8192;
/// The default body limit: 1 MiB.
pub const DEFAULT_MAX_BODY_KIB: u32 = 1024;
/// The longest a request may take from connecting to the last body byte, whatever the table says.
pub const HARD_MAX_TIMEOUT_SECONDS: u32 = 30;
/// The default time limit.
pub const DEFAULT_TIMEOUT_SECONDS: u32 = 10;

/// `[mod_http]`: one table per mod id.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct ModHttp(pub BTreeMap<String, ModHttpRule>);

/// `[mod_http.<mod id>]`: what one mod may reach.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModHttpRule {
    /// `host` (the scheme's default port: 80 for http, 443 for https) or `host:port` (that port only); an IPv6
    /// address is written `[::1]:8080`. Exact names, compared without case; no wildcards, no paths, no schemes.
    pub hosts: Vec<String>,
    /// A grant of its own, written as `hosts` is: each entry is reached, at its port, at whatever addresses its DNS
    /// returns, a loopback, private, link-local or shared one included. The admin's opt-in for a local service, which
    /// trusts that name's DNS. A name in `hosts` alone reaches public addresses only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub local_hosts: Vec<String>,
    /// The longest response body, in KiB; a longer one fails the request.
    pub max_body_kib: u32,
    /// The longest a request may take, in seconds.
    pub timeout_seconds: u32,
}

impl Default for ModHttpRule {
    fn default() -> Self {
        Self {
            hosts: Vec::new(),
            local_hosts: Vec::new(),
            max_body_kib: DEFAULT_MAX_BODY_KIB,
            timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
        }
    }
}

/// Why a request URL was not allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlRefusal {
    /// Not an absolute `http` or `https` URL with a host, or it carries a user name or password.
    Invalid,
    /// A well-formed URL whose host and port the mod's table does not list.
    HostNotAllowed,
}

impl ModHttp {
    pub fn is_default(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the tables are well formed: a mod id of `[a-z0-9_]{1,64}`, valid host entries, limits in range.
    pub fn check(&self) -> Result<(), String> {
        for (id, rule) in &self.0 {
            let plain = !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !plain {
                return Err(format!(
                    "mod_http.{id}: a mod id is 1 to 64 of a-z, 0-9 and _"
                ));
            }
            if !(1..=HARD_MAX_BODY_KIB).contains(&rule.max_body_kib) {
                return Err(format!(
                    "mod_http.{id}.max_body_kib must be from 1 to {HARD_MAX_BODY_KIB}"
                ));
            }
            if !(1..=HARD_MAX_TIMEOUT_SECONDS).contains(&rule.timeout_seconds) {
                return Err(format!(
                    "mod_http.{id}.timeout_seconds must be from 1 to {HARD_MAX_TIMEOUT_SECONDS}"
                ));
            }
            for (list, entries) in [("hosts", &rule.hosts), ("local_hosts", &rule.local_hosts)] {
                for entry in entries {
                    entry
                        .parse::<HostEntry>()
                        .map_err(|e| format!("mod_http.{id}.{list}: {entry:?}: {e}"))?;
                }
            }
        }
        Ok(())
    }

    /// The table of mod `id`, if it has one.
    pub fn rule(&self, id: &str) -> Option<&ModHttpRule> {
        self.0.get(id)
    }
}

/// One `hosts` entry: a lowercase host and the port it names, if any.
#[derive(Debug, PartialEq, Eq)]
struct HostEntry {
    host: String,
    port: Option<u16>,
}

/// One spelling per host and port for permission decisions. Keep an omitted
/// port distinct: it follows the scheme, while an explicit port is fixed.
pub fn canonical_host_entry(text: &str) -> Result<String, &'static str> {
    let HostEntry { host, port } = text.parse()?;
    Ok(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

impl std::str::FromStr for HostEntry {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (inside, after) = rest.split_once(']').ok_or("an unclosed [")?;
            let port = match after {
                "" => None,
                _ => Some(after.strip_prefix(':').ok_or("text after ]")?),
            };
            let ip = inside
                .parse::<Ipv6Addr>()
                .map_err(|_| "not an IPv6 address")?;
            (format!("[{ip}]"), port)
        } else {
            let (host, port) = match text.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (text, None),
            };
            let label_chars = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
            if host.is_empty()
                || host.len() > 253
                || !host.chars().all(label_chars)
                || host.starts_with(['.', '-'])
                || host.ends_with(['.', '-'])
                || host.contains("..")
            {
                return Err(
                    "not a plain host name or IPv4 address (no scheme, path, user or wildcard)",
                );
            }
            (host.to_ascii_lowercase(), port)
        };
        let port = match port {
            None => None,
            Some(digits) => Some(
                digits
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0 && !digits.starts_with('+'))
                    .ok_or("a port is 1 to 65535")?,
            ),
        };
        Ok(Self { host, port })
    }
}

/// A URL a mod's table allows, and where the request may connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allowed {
    /// The normalised URL: the text to request, whose host the request and TLS name.
    pub url: String,
    /// The name to resolve, or the literal address.
    pub host: Target,
    /// The port to dial.
    pub port: u16,
    /// Whether a local address may be dialled: the host is a literal address the admin listed, or a `local_hosts`
    /// name.
    pub local: bool,
}

/// A URL's host: a name to resolve, or a literal address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A domain name, lowercase.
    Name(String),
    Address(IpAddr),
}

impl Allowed {
    /// Whether the request may dial `ip`, one of the addresses its host resolved to.
    pub fn may_dial(&self, ip: IpAddr) -> bool {
        self.local || is_public(ip)
    }
}

/// A client mod's HTTP URL: any public `http`/`https` host, no local address.
pub fn allow_public(url: &str) -> Result<Allowed, UrlRefusal> {
    allow_public_scheme(url, &["http", "https"])
}

/// A client mod's WebSocket URL: any public `ws`/`wss` host, no local address.
pub fn allow_public_websocket(url: &str) -> Result<Allowed, UrlRefusal> {
    allow_public_scheme(url, &["ws", "wss"])
}

fn allow_public_scheme(url: &str, schemes: &[&str]) -> Result<Allowed, UrlRefusal> {
    let url = url::Url::parse(url).map_err(|_| UrlRefusal::Invalid)?;
    if !schemes.contains(&url.scheme()) || !url.username().is_empty() || url.password().is_some() {
        return Err(UrlRefusal::Invalid);
    }
    let host = match url.host().ok_or(UrlRefusal::Invalid)? {
        url::Host::Domain(name) => Target::Name(name.to_ascii_lowercase()),
        url::Host::Ipv4(ip) => Target::Address(ip.into()),
        url::Host::Ipv6(ip) => Target::Address(ip.into()),
    };
    let port = url
        .port()
        .or_else(|| match url.scheme() {
            "http" | "ws" => Some(80),
            "https" | "wss" => Some(443),
            _ => None,
        })
        .ok_or(UrlRefusal::Invalid)?;
    Ok(Allowed {
        url: url.into(),
        host,
        port,
        local: false,
    })
}

impl ModHttpRule {
    /// The URL and where it may connect when it is an `http` or `https` URL to a listed host. Only the mod's own
    /// `hosts` and `local_hosts` count; a URL with a user name or password, another scheme or no host is `Invalid`.
    pub fn allow(&self, url: &str) -> Result<Allowed, UrlRefusal> {
        let url = url::Url::parse(url).map_err(|_| UrlRefusal::Invalid)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(UrlRefusal::Invalid);
        }
        let host = match url.host().ok_or(UrlRefusal::Invalid)? {
            url::Host::Domain(name) => Target::Name(name.to_ascii_lowercase()),
            url::Host::Ipv4(ip) => Target::Address(ip.into()),
            url::Host::Ipv6(ip) => Target::Address(ip.into()),
        };
        let port = url.port_or_known_default().ok_or(UrlRefusal::Invalid)?;
        let name = url
            .host_str()
            .ok_or(UrlRefusal::Invalid)?
            .to_ascii_lowercase();
        let lists = |entries: &[String]| {
            entries
                .iter()
                .filter_map(|entry| entry.parse::<HostEntry>().ok())
                .any(|entry| {
                    let host_matches = match &host {
                        Target::Address(IpAddr::V6(url_ip)) => entry
                            .host
                            .strip_prefix('[')
                            .and_then(|s| s.strip_suffix(']'))
                            .and_then(|s| s.parse::<Ipv6Addr>().ok())
                            .is_some_and(|entry_ip| entry_ip == *url_ip),
                        _ => entry.host == name,
                    };
                    host_matches
                        && match entry.port {
                            // The URL's own port, which the url crate drops when it is the scheme's default.
                            None => url.port().is_none(),
                            Some(listed) => listed == port,
                        }
                })
        };
        let local_name = lists(&self.local_hosts);
        if !local_name && !lists(&self.hosts) {
            return Err(UrlRefusal::HostNotAllowed);
        }
        // An entry matches only its exact text, so a literal host is an address the admin wrote down.
        let literal = matches!(host, Target::Address(_));
        Ok(Allowed {
            url: url.into(),
            host,
            port,
            local: literal || local_name,
        })
    }

    /// The body limit in bytes, within the hard maximum.
    pub fn max_body_bytes(&self) -> u64 {
        u64::from(self.max_body_kib.clamp(1, HARD_MAX_BODY_KIB)) * 1024
    }

    /// The time limit, within the hard maximum.
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(
            self.timeout_seconds.clamp(1, HARD_MAX_TIMEOUT_SECONDS),
        ))
    }
}

/// Whether `ip` is a public unicast address, the only kind a name in `hosts` may reach. IPv4 is not public in
/// "this network" and unspecified, loopback, private, link-local, shared (100.64/10), benchmarking, IETF,
/// documentation, multicast, reserved and broadcast. An IPv4 address carried in IPv6 (mapped, compatible, NAT64 or
/// 6to4) is judged as that IPv4 address; any other IPv6 address is public only in global unicast space (2000::/3)
/// outside the IANA special-purpose blocks that are not globally reachable.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || (a == 100 && (b & 0xc0) == 64)
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 192 && b == 0 && c == 0)
        || ip.is_documentation()
        || ip.is_multicast()
        || a >= 240)
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let tail = |hi: u16, lo: u16| {
        let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
        Ipv4Addr::new(a, b, c, d)
    };
    let carried = match s {
        // Mapped and compatible (`::` and `::1` included, as 0.0.0.0 and 0.0.0.1).
        [0, 0, 0, 0, 0, 0xffff | 0, ..] => Some(tail(s[6], s[7])),
        [0x64, 0xff9b, 0, 0, 0, 0, ..] => Some(tail(s[6], s[7])),
        [0x2002, hi, lo, ..] => Some(tail(hi, lo)),
        _ => None,
    };
    if let Some(v4) = carried {
        return public_v4(v4);
    }
    // Global unicast only: this leaves out ::/8, 100::/64, 64:ff9b:1::/48, 5f00::/16, unique-local, link-local,
    // site-local and multicast, and every block not yet allocated.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    // IETF protocol assignments, 2001::/23: not globally reachable (Teredo, benchmarking 2001:2::/48, ORCHID
    // 2001:10::/28 among them) except the entries the registry marks so.
    if s[0] == 0x2001 && s[1] < 0x0200 {
        return matches!(s, [_, 1, 0, 0, 0, 0, 0, 1..=3])
            || s[1] == 3
            || (s[1] == 4 && s[2] == 0x112)
            || (s[1] & 0xfff0) == 0x20
            || (s[1] & 0xfff0) == 0x30;
    }
    // Documentation: 2001:db8::/32 and 3fff::/20.
    !((s[0] == 0x2001 && s[1] == 0x0db8) || (s[0] == 0x3fff && s[1] < 0x1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IPv6 is public only in global unicast space (2000::/3), and not in an IANA special-purpose block that is not
    /// globally reachable.
    #[test]
    fn ipv6_is_public_only_in_global_unicast_outside_special_blocks() {
        for (block, local) in [
            ("outside 2000::/3", "4000::1"),
            ("outside 2000::/3", "1000::1"),
            ("discard-only 100::/64", "100::1"),
            ("SRv6 SIDs 5f00::/16", "5f00::1"),
            ("documentation 2001:db8::/32", "2001:db8:ffff::1"),
            ("documentation 3fff::/20", "3fff::1"),
            ("documentation 3fff::/20", "3fff:fff:ffff::1"),
            ("benchmarking 2001:2::/48", "2001:2::1"),
            ("benchmarking 2001:2::/48", "2001:2:0:ffff::1"),
            ("ORCHID 2001:10::/28", "2001:10::1"),
            ("ORCHID 2001:10::/28", "2001:1f::1"),
            ("Teredo 2001::/32", "2001:0:4136:e378::1"),
            ("IETF protocol assignments 2001::/23", "2001:1::4"),
            ("IETF protocol assignments 2001::/23", "2001:1ff::1"),
            ("local-use NAT64 64:ff9b:1::/48", "64:ff9b:1::1"),
        ] {
            assert!(!is_public(local.parse().unwrap()), "{block}: {local}");
        }
        // Global unicast, and the 2001::/23 entries IANA marks globally reachable.
        for (block, public) in [
            ("global unicast", "2606:4700::1111"),
            ("global unicast", "2001:4860:4860::8888"),
            ("just past 2001::/23", "2001:200::1"),
            ("just past 3fff::/20", "3fff:1000::1"),
            ("PCP anycast", "2001:1::1"),
            ("TURN anycast", "2001:1::2"),
            ("DNS-SD SRP anycast", "2001:1::3"),
            ("AMT 2001:3::/32", "2001:3::1"),
            ("AS112-v6 2001:4:112::/48", "2001:4:112::1"),
            ("ORCHIDv2 2001:20::/28", "2001:20::1"),
            ("Drone remote ID 2001:30::/28", "2001:30::1"),
            ("AS112 delegation 2620:4f:8000::/48", "2620:4f:8000::1"),
        ] {
            assert!(is_public(public.parse().unwrap()), "{block}: {public}");
        }
    }

    #[test]
    fn only_public_unicast_addresses_are_public() {
        for public in [
            "1.1.1.1",
            "93.184.215.14",
            "100.63.255.255",
            "100.128.0.0",
            "172.32.0.1",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
        for local in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.0.9",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "198.18.0.1",
            "192.0.0.8",
            "192.0.2.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "64:ff9b:1::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::10.0.0.1",
            "64:ff9b::a00:1",
            "2002:c0a8:101::1",
        ] {
            assert!(!is_public(local.parse().unwrap()), "{local}");
        }
    }

    #[test]
    fn a_local_address_needs_a_literal_entry_or_local_hosts() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let public: IpAddr = "1.1.1.1".parse().unwrap();
        let r = ModHttpRule {
            hosts: vec![
                "api.example.com".into(),
                "127.0.0.1:8080".into(),
                "[::1]:9".into(),
            ],
            local_hosts: vec!["nas.lan:8080".into()],
            ..Default::default()
        };
        // A name in `hosts`: public addresses only.
        let named = r.allow("https://api.example.com/").unwrap();
        assert_eq!(
            (named.host.clone(), named.port, named.local),
            (Target::Name("api.example.com".into()), 443, false)
        );
        assert!(named.may_dial(public) && !named.may_dial(loopback));
        // A literal the admin wrote down, IPv4 or IPv6, and a `local_hosts` name: local addresses too.
        for local in [
            "http://127.0.0.1:8080/",
            "http://[::1]:9/",
            "http://NAS.lan:8080/x",
        ] {
            let allowed = r.allow(local).unwrap();
            assert!(allowed.local && allowed.may_dial(loopback), "{local}");
        }
        // `local_hosts` lists hosts like `hosts`: another port is not listed.
        assert_eq!(
            r.allow("http://nas.lan/").unwrap_err(),
            UrlRefusal::HostNotAllowed
        );
        // Another spelling of a listed literal is that literal.
        assert!(r.allow("http://2130706433:8080/").unwrap().local);
    }

    fn rule(hosts: &[&str]) -> ModHttpRule {
        ModHttpRule {
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn nothing_is_allowed_by_default() {
        let none = ModHttp::default();
        assert!(none.is_default() && none.rule("any").is_none());
        assert_eq!(
            rule(&[]).allow("https://example.com/").unwrap_err(),
            UrlRefusal::HostNotAllowed
        );
    }

    #[test]
    fn a_host_entry_names_a_host_and_its_port() {
        let r = rule(&["Example.com", "127.0.0.1:8080", "[::1]:9"]);
        assert!(r.allow("https://example.com/a?b=c#d").is_ok());
        // No port in the entry: the scheme's default port only, over either scheme.
        assert!(r.allow("http://EXAMPLE.com:80/").is_ok());
        assert!(r.allow("https://example.com:443/").is_ok());
        for other in ["https://example.com:8443/", "https://www.example.com/"] {
            assert_eq!(
                r.allow(other).unwrap_err(),
                UrlRefusal::HostNotAllowed,
                "{other}"
            );
        }
        assert!(r.allow("http://127.0.0.1:8080/x").is_ok());
        assert_eq!(
            r.allow("http://127.0.0.1/").unwrap_err(),
            UrlRefusal::HostNotAllowed
        );
        assert!(r.allow("http://[::1]:9/").is_ok());
    }

    #[test]
    fn a_url_cannot_smuggle_another_host_past_the_list() {
        let r = rule(&["example.com"]);
        for bad in [
            "https://example.com@evil.test/",
            "https://user:pw@example.com/",
            "ftp://example.com/",
            "file:///etc/passwd",
            "example.com",
        ] {
            assert_eq!(r.allow(bad).unwrap_err(), UrlRefusal::Invalid, "{bad}");
        }
        for other in [
            "https://example.com.evil.test/",
            "https://evil.test/?example.com",
            "https://example.com%2eevil.test/",
            // The URL crate reads this as host `x`, and the request goes to the URL it normalised.
            "https:///x",
        ] {
            assert!(r.allow(other).is_err(), "{other}");
        }
    }

    #[test]
    fn the_tables_are_checked() {
        let parse = |text: &str| toml::from_str::<ModHttp>(text).unwrap();
        assert!(
            parse("[a_mod]\nhosts = [\"example.com\", \"[::1]:80\"]\n")
                .check()
                .is_ok()
        );
        for bad in [
            "[Bad]\nhosts = []\n",
            "[a]\nhosts = [\"https://example.com\"]\n",
            "[a]\nhosts = [\"*.example.com\"]\n",
            "[a]\nhosts = [\"example.com/path\"]\n",
            "[a]\nhosts = [\"example.com:0\"]\n",
            "[a]\nhosts = [\"example.com:99999\"]\n",
            "[a]\nhosts = [\"::1\"]\n",
            "[a]\nlocal_hosts = [\"*.lan\"]\n",
            "[a]\nmax_body_kib = 0\n",
            "[a]\nmax_body_kib = 8193\n",
            "[a]\ntimeout_seconds = 31\n",
        ] {
            assert!(parse(bad).check().is_err(), "{bad}");
        }
        assert!(toml::from_str::<ModHttp>("[a]\nhost = []\n").is_err());
    }

    #[test]
    fn limits_stay_inside_the_hard_maximum() {
        let mut r = rule(&[]);
        assert_eq!(r.max_body_bytes(), 1 << 20);
        assert_eq!(r.timeout().as_secs(), 10);
        r.max_body_kib = u32::MAX;
        r.timeout_seconds = u32::MAX;
        assert_eq!(r.max_body_bytes(), 8 << 20);
        assert_eq!(r.timeout().as_secs(), 30);
    }

    #[test]
    fn client_urls_reach_public_hosts_only_by_scheme() {
        assert!(allow_public("https://example.com/path").is_ok());
        assert!(allow_public("http://example.com").is_ok());
        assert!(allow_public_websocket("wss://example.com/socket").is_ok());
        assert!(allow_public_websocket("ws://example.com/socket").is_ok());
        assert_eq!(allow_public("wss://example.com/"), Err(UrlRefusal::Invalid));
        assert_eq!(
            allow_public_websocket("https://example.com/"),
            Err(UrlRefusal::Invalid)
        );
        assert_eq!(allow_public("ftp://example.com/"), Err(UrlRefusal::Invalid));
        assert_eq!(
            allow_public("https://user:pw@example.com/"),
            Err(UrlRefusal::Invalid)
        );
        assert_eq!(
            allow_public("https://[::1]/"),
            Ok(Allowed {
                url: "https://[::1]/".into(),
                host: Target::Address("::1".parse().unwrap()),
                port: 443,
                local: false,
            })
        );
    }

    #[test]
    fn non_canonical_ipv6_entries_match_normalised_urls() {
        let toml = "[my_mod]\nhosts = [\"[0:0:0:0:0:0:0:1]:8080\", \"[2606:4700:4700:0000:0000:0000:0000:1111]\", \"[::ffff:102:304]:8080\"]\n";
        let table: ModHttp = toml::from_str(toml).unwrap();
        assert!(table.check().is_ok());
        let rule = table.rule("my_mod").unwrap();
        assert!(rule.allow("http://[0:0:0:0:0:0:0:1]:8080/ping").is_ok());
        assert!(rule.allow("http://[::1]:8080/ping").is_ok());
        assert!(rule.allow("https://[2606:4700:4700::1111]/v1").is_ok());
        assert!(rule.allow("http://[::ffff:102:304]:8080/mapped").is_ok());
        assert!(rule.allow("http://[::ffff:1.2.3.4]:8080/mapped").is_ok());
        assert_eq!(
            rule.allow("http://[::1]:9090/ping").unwrap_err(),
            UrlRefusal::HostNotAllowed
        );
    }
}
