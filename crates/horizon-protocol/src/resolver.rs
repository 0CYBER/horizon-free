//! Minecraft server DNS redirects (`ServerRedirectHandler` / `ServerNameResolver`).
//! Port 25565 asks for `_minecraft._tcp.<host>`'s SRV record; no record or a
//! failed query leaves the original address in use. Login uses the resolved
//! host and port; status requests keep the original address.
use crate::{Error, Result};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, ToSocketAddrs};

mod dns;

#[derive(Debug)]
pub(crate) struct Resolved {
    pub host: String,
    pub port: u16,
    pub addresses: Vec<SocketAddr>,
}

pub(crate) fn resolve(host: &str, port: u16) -> Result<Resolved> {
    resolve_with(host, port, srv_redirect, resolve_addresses)
}

pub(crate) fn resolve_addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    resolve_addresses_with(host, port, interface_index)
}

fn resolve_addresses_with(
    host: &str,
    port: u16,
    interface_index: impl FnOnce(&str) -> Option<u32>,
) -> Result<Vec<SocketAddr>> {
    if let Some(address) = scoped_ipv6_address(host, port, interface_index) {
        return address.map(|address| vec![address]);
    }
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.collect())
        .map_err(|e| Error::unknown_host(host, Some(&e)))
}

fn scoped_ipv6_address(
    host: &str,
    port: u16,
    interface_index: impl FnOnce(&str) -> Option<u32>,
) -> Option<Result<SocketAddr>> {
    let (address, scope) = host.rsplit_once('%')?;
    let address = address.parse::<Ipv6Addr>().ok()?;
    Some((|| {
        let scope_id = scope.parse::<u32>().ok().or_else(|| interface_index(scope));
        let scope_id = scope_id.ok_or_else(|| {
            Error::unknown_host(host, Some(&format!("unknown IPv6 scope {scope}")))
        })?;
        Ok(SocketAddr::V6(SocketAddrV6::new(
            address, port, 0, scope_id,
        )))
    })())
}

fn interface_index(name: &str) -> Option<u32> {
    #[cfg(unix)]
    {
        nix::net::if_::if_nametoindex(name).ok()
    }
    #[cfg(windows)]
    {
        ipconfig::get_adapters()
            .ok()?
            .into_iter()
            .find_map(|adapter| {
                (adapter.adapter_name().eq_ignore_ascii_case(name)
                    || adapter.friendly_name().eq_ignore_ascii_case(name))
                .then_some(adapter.ipv6_if_index())
                .filter(|&index| index != 0)
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = name;
        None
    }
}

fn is_ip_literal(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
        || host
            .rsplit_once('%')
            .is_some_and(|(address, _)| address.parse::<Ipv6Addr>().is_ok())
}

/// `ServerNameResolver.resolveAddress`: keep the selected host and port with
/// its socket addresses, including a single SRV redirect.
fn resolve_with(
    host: &str,
    port: u16,
    srv: impl FnOnce(&str) -> Option<(String, u16)>,
    addresses: impl FnOnce(&str, u16) -> Result<Vec<SocketAddr>>,
) -> Result<Resolved> {
    // Vanilla also asks for `_minecraft._tcp.127.0.0.1`, which never has a
    // record: IP literals and localhost skip the query.
    if port == 25565
        && !is_ip_literal(host)
        && host != "localhost"
        && let Some((target, target_port)) =
            srv(&format!("_minecraft._tcp.{}.", host.trim_end_matches('.')))
    {
        // No second SRV lookup at the target, and no fallback to the original
        // host when the target is unknown.
        return Ok(Resolved {
            addresses: addresses(&target, target_port)?,
            host: target,
            port: target_port,
        });
    }
    Ok(Resolved {
        addresses: addresses(host, port)?,
        host: host.to_owned(),
        port,
    })
}

/// Where a server address leads (`ServerRedirectHandler`): its `_minecraft._tcp` SRV target when
/// the port is 25565 and the host a name, else the host and port as given. No address lookup.
pub fn server_redirect(host: &str, port: u16) -> (String, u16) {
    resolve_with(host, port, srv_redirect, |_, _| Ok(Vec::new()))
        .map_or_else(|_| (host.to_owned(), port), |r| (r.host, r.port))
}

fn srv_redirect(name: &str) -> Option<(String, u16)> {
    dns::query_srv(name, &dns::system_name_servers(), dns::SERVER_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compared with ServerNameResolver by tools/test_server_address_parity.py.
    #[test]
    fn login_handshake_address_matches_vanilla() {
        for (scenario, port, redirected) in [
            ("direct", 25565, false),
            ("redirect", 25565, true),
            ("explicit", 25566, false),
        ] {
            let result = resolve_with(
                "play.example.org",
                port,
                |_| redirected.then(|| ("backend.example.org.".into(), 25570)),
                |_, port| Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))]),
            )
            .unwrap();
            let expected = if redirected {
                ("backend.example.org.", 25570)
            } else {
                ("play.example.org", port)
            };
            assert_eq!((result.host.as_str(), result.port), expected);
            assert_eq!(result.addresses[0].port(), expected.1);
            println!("server_address={scenario}:{}:{}", result.host, result.port);
        }
    }

    #[test]
    fn redirects_default_port_even_when_the_original_host_has_no_addresses() {
        let result = resolve_with(
            "play.example.org",
            25565,
            |name| {
                assert_eq!(name, "_minecraft._tcp.play.example.org.");
                Some(("backend.example.org.".into(), 25570))
            },
            |host, port| {
                assert_eq!((host, port), ("backend.example.org.", 25570));
                Ok(vec!["127.0.0.1:25570".parse().unwrap()])
            },
        )
        .unwrap();
        assert_eq!(
            result.addresses,
            vec!["127.0.0.1:25570".parse::<SocketAddr>().unwrap()]
        );
    }

    #[test]
    fn no_record_or_lookup_failure_keeps_the_original_address() {
        resolve_with(
            "play.example.org",
            25565,
            |_| None,
            |host, port| {
                assert_eq!((host, port), ("play.example.org", 25565));
                Ok(vec![])
            },
        )
        .unwrap();
    }

    #[test]
    fn explicit_nondefault_ports_and_ip_literals_do_not_query_srv() {
        for (host, port) in [
            ("play.example.org", 25570),
            ("127.0.0.1", 25565),
            ("::1", 25565),
            ("localhost", 25565),
        ] {
            resolve_with(
                host,
                port,
                |_| panic!("unexpected SRV query"),
                |actual, actual_port| {
                    assert_eq!((actual, actual_port), (host, port));
                    Ok(vec![])
                },
            )
            .unwrap();
        }
    }

    #[test]
    fn scoped_ipv6_server_address_keeps_interface_scope_without_srv_lookup() {
        let address = "[fe80::1%en0]:25565";
        assert!(crate::servers::is_valid_address(address));
        let (host, port) = crate::servers::parse_address(address).unwrap();
        let resolved = resolve_with(
            &host,
            port,
            |_| panic!("scoped IPv6 literals do not use SRV"),
            |host, port| {
                resolve_addresses_with(host, port, |scope| {
                    assert_eq!(scope, "en0");
                    Some(7)
                })
            },
        )
        .unwrap();

        assert_eq!(resolved.host, "fe80::1%en0");
        assert_eq!(resolved.port, 25565);
        assert_eq!(
            resolved.addresses,
            vec![SocketAddr::V6(SocketAddrV6::new(
                "fe80::1".parse().unwrap(),
                25565,
                0,
                7,
            ))]
        );
    }

    #[test]
    fn numeric_ipv6_scope_id_does_not_require_interface_lookup() {
        let (host, port) = crate::servers::parse_address("[fe80::1%7]:25565").unwrap();
        let resolved = resolve_with(
            &host,
            port,
            |_| panic!("scoped IPv6 literals do not use SRV"),
            |host, port| {
                resolve_addresses_with(host, port, |_| {
                    panic!("numeric scope IDs do not require an interface lookup")
                })
            },
        )
        .unwrap();

        assert_eq!(resolved.host, "fe80::1%7");
        assert_eq!(resolved.port, 25565);
        assert_eq!(
            resolved.addresses,
            vec![SocketAddr::V6(SocketAddrV6::new(
                "fe80::1".parse().unwrap(),
                25565,
                0,
                7,
            ))]
        );
    }

    /// An unknown interface name is an unknown host, as vanilla's failed
    /// `InetAddress.getByName` is (`disconnect.unknownHost`).
    #[test]
    fn unknown_ipv6_scope_is_an_unknown_host() {
        let error = resolve_addresses_with("fe80::1%nosuchif0", 25565, |_| None).unwrap_err();
        assert!(error.is_unknown_host(), "{error}");
    }

    #[test]
    fn fully_qualified_host_does_not_get_a_second_trailing_dot() {
        resolve_with(
            "play.example.org.",
            25565,
            |name| {
                assert_eq!(name, "_minecraft._tcp.play.example.org.");
                None
            },
            |_, _| Ok(vec![]),
        )
        .unwrap();
    }

    #[test]
    fn unknown_redirect_target_does_not_fall_back_to_the_original() {
        let result = resolve_with(
            "play.example.org",
            25565,
            |_| Some(("missing.example.org.".into(), 25570)),
            |host, _| {
                assert_eq!(host, "missing.example.org.");
                Err(Error::new("unknown redirected host"))
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "unknown redirected host");
    }

    #[test]
    #[ignore = "daily"]
    fn literal_address_can_connect_without_dns() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let connection = crate::connection::Connection::connect_server(
            "127.0.0.1",
            address.port(),
            std::time::Duration::from_secs(1),
        )
        .unwrap();
        let (accepted, _) = listener.accept().unwrap();
        drop((connection, accepted));
    }
}
