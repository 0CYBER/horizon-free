//! The proxy every download and request goes through, when the player needs one: a school's or an
//! office's, or a country where a host is unreachable. The Settings page's Proxy row (kept as
//! `proxy` in `settings.json`) wins; without it the usual `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`
//! and `NO_PROXY` variables apply, so a launcher started from a shell that has them needs nothing.
//!
//! What goes through it: Horizon's releases and the launcher's own update, Minecraft's files and
//! Java from Mojang, Modrinth, CurseForge, Horizon's mod registry, pictures, Microsoft sign-in,
//! Tailscale's API, the jars a modpack import downloads, and the crates and horizon-mixins a
//! native build's Cargo downloads ([`for_programs`]). A local address never does, and the
//! Servers page's calls to a game server's API (`servers.rs`) build their agent without it: they
//! are on loopback and asked every second.
//!
//! Which hosts are reached directly, and how an address is read, are `horizon-port-pack`'s rules
//! (`crates/horizon-port-pack/src/net.rs`): the jars an import fetches are downloaded there, and
//! the same hosts have to be left alone on both sides. This module adds what is the launcher's
//! own — the setting in `settings.json`, kept in memory so a request doesn't read the file — and
//! hands the address to the parts that build their agents.
use crate::backend::Settings;
use rustls::pki_types::CertificateDer;
use rustls::RootCertStore;
use std::io::BufReader;
use std::sync::{Arc, Mutex, MutexGuard};

pub type ProxyState = Option<(Option<String>, Option<String>)>;

/// The launcher's setting, as `announce` last read it, or None before it has: a request shouldn't
/// read `settings.json` every time, and an import fetches hundreds of jars.
static SET: Mutex<ProxyState> = Mutex::new(None);

static SHARED_TLS_CONFIG: Mutex<Option<Arc<rustls::ClientConfig>>> = Mutex::new(None);

/// The proxy address to reach `url` through: the launcher's setting, else the environment's, unless
/// `url` is a local address or `NO_PROXY` names its host.
pub fn spec_for(url: &str) -> Option<String> {
    let scheme = horizon_port_pack::net::scheme_of(url)?;
    if horizon_port_pack::net::direct(url) {
        return None;
    }
    setting().or_else(|| horizon_port_pack::net::env_for(scheme))
}

/// The proxy to reach `url` through: `spec_for`'s address, read as one.
pub fn for_url(url: &str) -> Option<ureq::Proxy> {
    spec_for(url).and_then(|spec| horizon_port_pack::net::parse(&spec))
}

/// Parses certificates from PEM or DER bytes, returning only those that `RootCertStore::add`
/// accepts (valid CA certificates). Tries PEM first; if no certificates were added from a PEM
/// bundle (or the input is DER), falls back to DER.
///
/// This is the single parsing path shared by `validate_cert_file`, `update_shared_tls_config`,
/// and `downloads::build_client`, so both HTTP clients agree on which certificates from a
/// bundle are usable.
pub fn parse_certs(bytes: &[u8]) -> Vec<CertificateDer<'static>> {
    let mut valid = Vec::new();
    let mut test_store = RootCertStore::empty();

    let mut cursor = BufReader::new(bytes);
    for cert in rustls_pemfile::certs(&mut cursor).flatten() {
        let der = cert.clone();
        if test_store.add(cert).is_ok() {
            valid.push(der);
        }
    }

    if valid.is_empty() {
        let cert = CertificateDer::from(bytes.to_vec());
        let der = cert.clone();
        if test_store.add(cert).is_ok() {
            valid.push(der);
        }
    }

    valid
}

/// Validates that the certificate file exists and contains at least one valid CA certificate.
pub fn validate_cert_file(path_str: &str) -> Result<(), String> {
    let path = std::path::Path::new(path_str);
    if !path.exists() || !path.is_file() {
        return Err("Certificate file not found.".to_string());
    }
    let bytes = std::fs::read(path).map_err(|_| "Certificate file cannot be read.".to_string())?;
    if parse_certs(&bytes).is_empty() {
        return Err("Invalid or non-CA certificate file.".to_string());
    }
    Ok(())
}

fn update_shared_tls_config(path_str: Option<&str>) {
    let mut root_store = RootCertStore::empty();

    if let Ok(native_certs) = rustls_native_certs::load_native_certs() {
        for cert in native_certs {
            let _ = root_store.add(cert);
        }
    }
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    if let Some(p) = path_str {
        if let Ok(cert_bytes) = std::fs::read(p) {
            let certs = parse_certs(&cert_bytes);
            if certs.is_empty() {
                eprintln!(
                    "Warning: Failed to parse custom certificate {}. Using default roots.",
                    p
                );
            } else {
                for cert in certs {
                    let _ = root_store.add(cert);
                }
            }
        } else {
            eprintln!(
                "Warning: Failed to read custom certificate {}. Using default roots.",
                p
            );
        }
    }

    // `SSL_CERT_FILE` is a Unix convention that `rustls-native-certs` reads via openssl-probe.
    // Also read it explicitly here so it works on Windows and macOS, and so the UI's wording
    // ("SSL_CERT_FILE is used instead") is accurate on every platform.
    if let Ok(env_path) = std::env::var("SSL_CERT_FILE") {
        if !env_path.trim().is_empty() {
            match std::fs::read(env_path.trim()) {
                Ok(bytes) => {
                    let certs = parse_certs(&bytes);
                    for cert in certs {
                        let _ = root_store.add(cert);
                    }
                }
                Err(e) => {
                    eprintln!(
                        "Warning: Failed to read SSL_CERT_FILE {}: {e}",
                        env_path.trim()
                    );
                }
            }
        }
    }

    let config = match rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    {
        Ok(builder) => builder
            .with_root_certificates(root_store)
            .with_no_client_auth(),
        Err(e) => {
            eprintln!("Warning: Failed to build TLS config: {e}. Using default roots.");
            return;
        }
    };

    *SHARED_TLS_CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(config));
}

pub fn tls_config(builder: ureq::AgentBuilder) -> ureq::AgentBuilder {
    if let Some(config) = SHARED_TLS_CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        builder.tls_config(config.clone())
    } else {
        builder
    }
}

/// Whether `url` is on this computer: `localhost` (or a name under it), a loopback IP, as the
/// test fixtures serve plain http on the loopback. A DNS name that merely looks like one is not.
/// The host is read with the HTTP clients' own URL parser (reqwest's `Url`, the same WHATWG
/// parser ureq uses), not a raw-string split: the two disagree on a backslash in the authority
/// (`http://evil.example\@localhost/x` connects to `evil.example`), and classifying by the
/// string while fetching by the parse would let such an address pass as loopback.
pub(crate) fn loopback(url: &str) -> bool {
    let Some(host) = reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
    else {
        return false;
    };
    let host = host
        .trim()
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a fetch may start at `url`: https anywhere, or http on the loopback only. A profile
/// or manifest naming an http repository must not be able to make the launcher fetch its jars
/// (and the `.sha1` files that vouch for them) in the clear.
pub(crate) fn secure_url(url: &str) -> bool {
    match horizon_port_pack::net::scheme_of(url) {
        Some(scheme) if scheme.eq_ignore_ascii_case("https") => true,
        Some(scheme) if scheme.eq_ignore_ascii_case("http") => loopback(url),
        _ => false,
    }
}

/// `location` against `current`, as the clients resolve a redirect: the absolute address the
/// next hop would reach, for [`secure_url`] to judge before it is asked for. A loopback-initial
/// ureq agent cannot follow redirects itself (`https_only` is off for its own plain-http hop, so
/// ureq would follow a `302` to a plain-http remote address unchecked); its callers follow
/// hop by hop through this instead.
pub(crate) fn redirect_target(current: &str, location: &str) -> Option<String> {
    reqwest::Url::parse(current)
        .ok()?
        .join(location)
        .ok()
        .map(|joined| joined.to_string())
}

/// `builder`, reaching `url` through the proxy when one is set. For the parts that ask for a few
/// addresses; the ones that fetch file after file keep their agent instead (`keep`).
pub fn agent(mut builder: ureq::AgentBuilder, url: &str) -> ureq::AgentBuilder {
    builder = match for_url(url) {
        Some(proxy) => builder.proxy(proxy),
        None => builder,
    };
    tls_config(builder)
}

/// The launcher's setting for the programs it starts that download by themselves, in curl's
/// spelling, which they read: a native build's Cargo (`CARGO_HTTP_PROXY`), fetching crates and
/// horizon-mixins. None without one: they read the environment's then, as the launcher does.
pub fn for_programs() -> Option<String> {
    setting().map(crate::downloads::proxy_address)
}

/// Why `spec` can't be used as a proxy, or None when it can (empty means none).
pub fn refuse(spec: &str) -> Option<String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    if horizon_port_pack::net::host_of(spec).is_some_and(|host| host.starts_with('[')) {
        return Some(horizon_port_pack::net::IPV6_UNSUPPORTED.into());
    }
    // `ureq` takes `http://` without a host, which would leave a download failing with nothing
    // said about the proxy.
    if horizon_port_pack::net::parse(spec).is_none()
        || horizon_port_pack::net::host_of(spec).is_none_or(str::is_empty)
    {
        // Never the setting itself: Settings and the CLI show this, and it can hold a password
        // or a query.
        return Some(
            "This isn't a proxy address. Write it as http://host:port or socks5://host:port, \
             with no path or query."
                .into(),
        );
    }
    None
}

/// Tells the parts that build their own agents (`horizon-port-pack`) which proxy to use, and keeps
/// the setting for the launcher's own requests. Called with what `settings.json` holds: at start,
/// and whenever the player changes the setting.
///
/// The environment's is left to them: they read it per address (`HTTPS_PROXY` for an https jar,
/// `HTTP_PROXY` for an http one), the way the launcher does for its own.
pub fn announce(proxy: Option<String>, cert_path: Option<String>) {
    let spec = proxy.map(|p| p.trim().to_owned()).filter(|p| !p.is_empty());

    let path_for_config = cert_path.clone();

    {
        let mut set = held();
        *set = Some((spec.clone(), cert_path));
    }

    update_shared_tls_config(path_for_config.as_deref());

    horizon_port_pack::net::set_proxy(spec);
    let config = SHARED_TLS_CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    horizon_port_pack::net::set_tls_config(config);
}

pub fn cert_config() -> Option<String> {
    held().as_ref().and_then(|(_, cert)| cert.clone())
}

/// The launcher's setting: read from `settings.json` the first time it is needed and kept after
/// that, so a download doesn't read the file once per file.
fn setting() -> Option<String> {
    let mut set = held();
    if let Some((proxy, _)) = &*set {
        return proxy.clone();
    }
    let settings = Settings::load();
    let read = settings
        .proxy
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty());
    let cert_path = settings.custom_cert_path.clone();

    *set = Some((read.clone(), cert_path.clone()));
    drop(set);
    // The ureq agents build their TLS config from this one, so a cert read from the settings
    // reaches them as it reaches the reqwest clients.
    update_shared_tls_config(cert_path.as_deref());
    horizon_port_pack::net::set_proxy(read.clone());
    read
}

/// The setting's lock, even after a thread panicked while holding it: an address lost to a panic
/// is worse than an old one kept.
fn held() -> MutexGuard<'static, ProxyState> {
    SET.lock().unwrap_or_else(|e| e.into_inner())
}

/// Path to the custom CA certificate to pass to child processes (Cargo reads it via
/// `CARGO_HTTP_CAINFO`).
pub fn cert_for_programs() -> Option<String> {
    cert_config()
}

/// Held by the tests that change the TLS setting, which the whole test binary shares.
#[cfg(test)]
pub(crate) static TLS_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    const TEST_PEM: &str = r#"-----BEGIN CERTIFICATE-----
MIICbjCCAfOgAwIBAgIQYvYybOXE42hcG2LdnC6dlTAKBggqhkjOPQQDAzB4MQsw
CQYDVQQGEwJFUzERMA8GA1UECgwIRk5NVC1SQ00xDjAMBgNVBAsMBUNlcmVzMRgw
FgYDVQRhDA9WQVRFUy1RMjgyNjAwNEoxLDAqBgNVBAMMI0FDIFJBSVogRk5NVC1S
Q00gU0VSVklET1JFUyBTRUdVUk9TMB4XDTE4MTIyMDA5MzczM1oXDTQzMTIyMDA5
MzczM1oweDELMAkGA1UEBhMCRVMxETAPBgNVBAoMCEZOTVQtUkNNMQ4wDAYDVQQL
DAVDZXJlczEYMBYGA1UEYQwPVkFURVMtUTI4MjYwMDRKMSwwKgYDVQQDDCNBQyBS
QUlaIEZOTVQtUkNNIFNFUlZJRE9SRVMgU0VHVVJPUzB2MBAGByqGSM49AgEGBSuB
BAAiA2IABPa6V1PIyqvfNkpSIeSX0oNnnvBlUdBeh8dHsVnyV0ebAAKTRBdp20LH
sbI6GA60XYyzZl2hNPk2LEnb80b8s0RpRBNm/dfF/a82Tc4DTQdxz69qBdKiQ1oK
Um8BA06Oi6NCMEAwDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8BAf8EBAMCAQYwHQYD
VR0OBBYEFAG5L++/EYZg8k/QQW6rcx/n0m5JMAoGCCqGSM49BAMDA2kAMGYCMQCu
SuMrQMN0EfKVrRYj3k4MGuZdpSRea0R7/DjiT8ucRRcRTBQnJlU5dUoDzBOQn5IC
MQD6SmxgiHPz7riYYqnOK8LZiqZwMR2vsJRM60/G49HzYqc8/5MuB1xJAWdpEgJy
v+c=
-----END CERTIFICATE-----"#;

    #[test]
    fn a_local_address_takes_no_proxy() {
        assert_eq!(spec_for("http://127.0.0.1:8130/api/v1/status"), None);
        assert_eq!(spec_for("http://localhost/api/v1/status"), None);
        // The spellings `secure_url` allows as loopback are the ones reached directly:
        // a plain-http loopback address must never travel to a proxy in the clear.
        for url in [
            "http://localhost./api/v1/status",
            "http://2130706433/api/v1/status",
            "http://0x7f000001/api/v1/status",
            "http://[0:0:0:0:0:0:0:1]:9000/x",
        ] {
            assert!(secure_url(url), "{url}");
            assert_eq!(spec_for(url), None, "{url}");
        }
    }

    #[test]
    fn a_fetch_must_be_https_except_on_the_loopback() {
        for url in [
            "https://repo1.maven.org/maven2/org/x.jar",
            "https://127.0.0.1:8443/x.jar",
            "http://127.0.0.1:8130/api/v1/status",
            "http://127.34.0.9/x.jar",
            "http://localhost:8000/sdk.tar.gz",
            "http://sub.localhost/x",
            "http://[::1]:9000/x",
            "https://user@maven.example/x",
        ] {
            assert!(secure_url(url), "{url}");
        }
        for url in [
            "http://repo1.maven.org/maven2/org/x.jar",
            "http://maven.fabricmc.net/org/x.jar.sha1",
            "http://127.example.com/x",
            "http://127.0.0.1.evil.example/x",
            "http://example.localhost.evil.example/x",
            "http://[::ffff:127.0.0.1]/x",
            "http://0.0.0.0/x",
            "ftp://maven.example/x",
            "file:///tmp/x.jar",
            "data/a.jar",
            "http://user@evil.example/x",
            // A backslash ends the authority for the clients' parser, so these
            // connect to the first host, not the loopback name after the `\@`.
            "http://remote.example\\@localhost/org/lib/1.0/lib-1.0.jar",
            "http://evil.example\\@127.0.0.1/x.jar",
        ] {
            assert!(!secure_url(url), "{url}");
        }
        assert!(!loopback("http://remote.example\\@localhost/x.jar"));
        assert!(loopback("http://user@[::1]:9000/x"));
        assert!(!loopback("https://example.com/x"));
    }

    /// An address the launcher knows nothing about is one nothing is written for either.
    #[test]
    fn a_relative_address_has_no_scheme_to_read_a_proxy_for() {
        assert_eq!(spec_for("data/a.jar"), None);
    }

    #[test]
    fn a_proxy_address_is_checked_before_it_is_kept() {
        assert_eq!(refuse(""), None);
        assert_eq!(refuse("  "), None);
        assert_eq!(refuse("http://127.0.0.1:7890"), None);
        assert_eq!(refuse("127.0.0.1:7890"), None);
        assert_eq!(refuse("http://user:pass@proxy.local:3128"), None);
        assert!(refuse("http://").is_some());
        assert_eq!(refuse("socks5://127.0.0.1:7891"), None);
        assert_eq!(refuse("socks5h://user:pass@127.0.0.1:7891"), None);
        assert!(refuse("socks5://").is_some());
    }

    /// The reason is shown under the field and printed by `horizon-launcher settings set`.
    #[test]
    fn a_refused_address_keeps_its_credentials_to_itself() {
        let why = refuse("socks3://user:secret@127.0.0.1:7891").unwrap();
        assert!(
            !why.contains("secret") && !why.contains("127.0.0.1"),
            "{why}"
        );
        let why = refuse("http://user:secret@").unwrap();
        assert!(!why.contains("secret"), "{why}");
    }

    #[test]
    fn a_proxy_address_with_a_query_is_refused_without_repeating_it() {
        let why = refuse("http://user:SECRET@proxy.local:3128/?code=SECRET").unwrap();
        assert!(
            !why.contains("SECRET") && !why.contains("proxy.local"),
            "{why}"
        );
        assert!(refuse("http://proxy.local?code=SECRET").is_some());
        // An `@` in the query, which a split at the last `@` would read as credentials.
        let why = refuse("http://proxy.local:3128?x=SECRET@evil.example:1").unwrap();
        assert!(!why.contains("SECRET") && !why.contains("evil"), "{why}");
        assert_eq!(refuse("http://user:p@ss@proxy.local:3128"), None);
        // A percent-encoded query in the host.
        let why = refuse("http://proxy.local%3Fcode%3DSECRET:3128").unwrap();
        assert!(
            !why.contains("SECRET") && !why.contains("proxy.local"),
            "{why}"
        );
    }

    #[test]
    fn an_ipv6_proxy_address_is_refused_with_its_own_reason() {
        for spec in ["http://[::1]:3128", "socks5://u:p@[2001:db8::1]:1080/"] {
            assert_eq!(
                refuse(spec).as_deref(),
                Some("IPv6 proxy addresses aren't supported; use a host name or an IPv4 address."),
                "{spec}"
            );
        }
    }

    #[test]
    fn test_validate_cert_file() {
        let dir = std::env::temp_dir().join(format!("horizon-cert-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Missing file
        let missing = dir.join("missing_cert.pem");
        assert!(validate_cert_file(missing.to_str().unwrap()).is_err());

        // 2. Invalid content
        let invalid = dir.join("invalid_cert.txt");
        std::fs::write(&invalid, "not a cert").unwrap();
        assert!(validate_cert_file(invalid.to_str().unwrap()).is_err());

        // 3. Valid PEM
        let valid_pem = dir.join("valid_cert.pem");
        std::fs::write(&valid_pem, TEST_PEM).unwrap();
        assert!(validate_cert_file(valid_pem.to_str().unwrap()).is_ok());

        // 4. Valid DER (extracted from the PEM)
        let mut cursor = std::io::BufReader::new(TEST_PEM.as_bytes());
        let der_bytes = rustls_pemfile::certs(&mut cursor)
            .flatten()
            .next()
            .expect("Test PEM must contain a valid cert")
            .to_vec();

        let valid_der = dir.join("valid_cert.der");
        std::fs::write(&valid_der, der_bytes).unwrap();
        assert!(validate_cert_file(valid_der.to_str().unwrap()).is_ok());

        // Cleanup
        let _ = std::fs::remove_file(&invalid);
        let _ = std::fs::remove_file(&valid_pem);
        let _ = std::fs::remove_file(&valid_der);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn test_multi_cert_pem_bundle() {
        // A bundle with two certificates: parse_certs should accept at least one.
        let bundle = format!("{TEST_PEM}\n{TEST_PEM}");
        let dir =
            std::env::temp_dir().join(format!("horizon-multicert-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let path = dir.join("bundle.pem");
        std::fs::write(&path, &bundle).unwrap();

        assert!(validate_cert_file(path.to_str().unwrap()).is_ok());
        assert!(!parse_certs(bundle.as_bytes()).is_empty());

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn ssl_cert_file_is_read_from_the_environment() {
        // Snapshot and restore the previous value.
        let previous = std::env::var_os("SSL_CERT_FILE");
        let dir = std::env::temp_dir().join(format!("horizon-ssl-cert-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cert_path = dir.join("env_cert.pem");
        std::fs::write(&cert_path, TEST_PEM).unwrap();

        unsafe {
            std::env::set_var("SSL_CERT_FILE", cert_path.to_str().unwrap());
        }
        update_shared_tls_config(None);
        assert!(SHARED_TLS_CONFIG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some());

        match previous {
            Some(v) => unsafe {
                std::env::set_var("SSL_CERT_FILE", v);
            },
            None => unsafe {
                std::env::remove_var("SSL_CERT_FILE");
            },
        }
        let _ = std::fs::remove_file(&cert_path);
        let _ = std::fs::remove_dir(&dir);
    }

    /// One TLS connection after another on the loopback, each answered with an empty 200, by a
    /// server whose certificate only `tests/tls/ca.pem` vouches for.
    fn private_issuer_server() -> String {
        use std::io::{Read, Write};
        let chain = rustls_pemfile::certs(&mut &include_bytes!("../tests/tls/leaf.pem")[..])
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key =
            rustls_pemfile::private_key(&mut &include_bytes!("../tests/tls/leaf-key.pem")[..])
                .unwrap()
                .unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "https://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let connection = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut tls = rustls::StreamOwned::new(connection, socket);
                // A client that refuses the certificate ends the handshake here.
                if tls.read(&mut [0; 4096]).is_ok() {
                    let _ = tls.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                }
            }
        });
        url
    }

    /// Through a kept agent, so that changing only the certificate must also drop the old one.
    #[test]
    fn a_private_issuer_is_trusted_only_once_its_certificate_is_set() {
        let _lock = TLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let url = private_issuer_server();
        let get = || {
            let response = horizon_port_pack::net::agent(&url).get(&url).call();
            response.map(|r| r.status()).map_err(drop)
        };
        let ca = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tls/ca.pem");

        announce(None, None);
        assert!(get().is_err(), "the default roots must refuse it");
        announce(None, Some(ca.to_owned()));
        let trusted = get();
        announce(None, None);
        assert_eq!(trusted, Ok(200));
        assert!(get().is_err(), "removing the certificate must take effect");
    }
}
