//! Signing a client in for the game: the proxy does the login the game would do in online mode, since only
//! the side that ran it knows the connection's encryption key (the same exchange as the game's
//! lan/conn.rs, without a connection to the account service's other endpoints).

use super::wire::{Connection, KeyExchange, login, offline_uuid, translated_json};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// The account service's discovery document; `HORIZON_API_DISCOVERY` names another one, as the game's does.
const DISCOVERY: &str = "https://discovery.minecraftservices.com/minecraft/client";

/// How long the verify endpoint from the discovery document is kept: every login would otherwise fetch the
/// document again, doubling the calls to the account service.
const DISCOVERY_TTL: Duration = Duration::from_secs(300);

/// The verify endpoint last found, with the discovery URL it came from and when.
static VERIFY_ENDPOINT: Mutex<Option<(String, String, Instant)>> = Mutex::new(None);

/// Who is joining, as the account service (or the offline name) says.
pub struct Profile {
    pub uuid: u128,
    pub name: String,
    pub properties: Vec<login::Property>,
}

/// Online mode's key pair, made once.
pub struct Keys {
    key: KeyExchange,
    public_der: Vec<u8>,
}

impl Keys {
    pub fn generate() -> Result<Self, String> {
        let key =
            KeyExchange::generate().map_err(|e| format!("Failed to generate key pair: {e}"))?;
        Ok(Self {
            public_der: key.public_key_der().to_vec(),
            key,
        })
    }
}

/// A name the login accepts: what `ServerLoginPacketListenerImpl.isValidUsername` does.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 16 && name.chars().all(|c| c > ' ' && c < '\u{7f}')
}

/// The profile of `name`: offline, or after the encryption request and the account service's answer.
/// `Ok(Err(json))` is a refusal to show the client.
pub fn profile(
    c: &mut Connection,
    keys: Option<&Keys>,
    name: &str,
) -> Result<Result<Profile, String>, String> {
    let e = |e: super::wire::Error| e.to_string();
    let Some(keys) = keys else {
        return Ok(Ok(Profile {
            uuid: offline_uuid(name),
            name: name.to_owned(),
            properties: Vec::new(),
        }));
    };
    let session = super::wire::login_server::key_exchange(c, &keys.key, &keys.public_der, name)
        .map_err(|_| "Protocol error")?;
    let digest = session.authentication_digest();
    // Vanilla verifies the signature and runs `hasJoinedServer` before sending
    // `ApplyOptions`: a refused login goes out unencrypted.
    let profile = match has_joined(name, &digest) {
        Ok(Some(p)) => p,
        Ok(None) => {
            return Ok(Err(translated_json(
                "multiplayer.disconnect.unverified_username",
                "Failed to verify username!",
            )));
        }
        Err(_) => {
            return Ok(Err(translated_json(
                "multiplayer.disconnect.authservers_down",
                "Authentication servers are down. Please try again later, sorry!",
            )));
        }
    };
    super::wire::login_server::apply_encryption(c, &session).map_err(e)?;
    Ok(Ok(profile))
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build()
}

fn discovery_url() -> String {
    std::env::var("HORIZON_API_DISCOVERY")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| DISCOVERY.to_owned())
}

/// The session service's verify endpoint, from the discovery document at `discovery` (kept for a while).
fn verify_endpoint(discovery: &str) -> Result<String, String> {
    // The lock is not held over the request: logins must not queue behind a slow account service.
    if let Some((from, url, at)) = VERIFY_ENDPOINT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        && from == discovery
        && at.elapsed() < DISCOVERY_TTL
    {
        return Ok(url.clone());
    }
    let doc: serde_json::Value = agent()
        .get(discovery)
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))?;
    let url = doc
        .pointer("/discovery/session/endpoints/verify/uri")
        .and_then(|u| u.as_str())
        .ok_or("no session verify endpoint")?
        .to_owned();
    *VERIFY_ENDPOINT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((discovery.to_owned(), url.clone(), Instant::now()));
    Ok(url)
}

/// HasJoinedMinecraftServer: `Ok(None)` when the player did not join with this hash.
fn has_joined(name: &str, hash: &str) -> Result<Option<Profile>, String> {
    has_joined_via(&discovery_url(), name, hash)
}

fn has_joined_via(discovery: &str, name: &str, hash: &str) -> Result<Option<Profile>, String> {
    let url = verify_endpoint(discovery)?;
    let url = url.as_str();
    let separator = if url.contains('?') { '&' } else { '?' };
    let query = format!("username={}&serverId={}", encode(name), encode(hash));
    match agent().get(&format!("{url}{separator}{query}")).call() {
        Ok(response) => Ok(parse_joined(&response.into_string().unwrap_or_default())),
        Err(ureq::Error::Status(204 | 403 | 404, _)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                out.push(char::from(b))
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The answer: `id` (a UUID without dashes), `name` and `properties`. The name is the account's.
pub fn parse_joined(body: &str) -> Option<Profile> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let id = v.get("id")?.as_str()?;
    let uuid = u128::from_str_radix(&id.replace('-', ""), 16).ok()?;
    let properties = v
        .get("properties")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some(login::Property {
                name: p.get("name")?.as_str()?.to_owned(),
                value: p.get("value")?.as_str()?.to_owned(),
                signature: p
                    .get("signature")
                    .and_then(|s| s.as_str())
                    .map(str::to_owned),
            })
        })
        .collect();
    Some(Profile {
        uuid,
        name: v.get("name")?.as_str()?.to_owned(),
        properties,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_service_answer_gives_the_real_uuid_name_and_skin() {
        let body = r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","properties":[{"name":"textures","value":"e30=","signature":"s"}]}"#;
        let p = parse_joined(body).unwrap();
        assert_eq!(p.uuid, 0x069a79f444e94726a5befca90e38aaf5);
        assert_eq!(p.name, "Notch");
        assert_eq!(p.properties.len(), 1);
        assert_eq!(p.properties[0].signature.as_deref(), Some("s"));
        assert!(parse_joined("{}").is_none());
    }

    #[test]
    fn logins_share_one_fetch_of_the_discovery_document() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fetches = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = fetches.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0u8; 2048];
                let n = stream.read(&mut request).unwrap();
                let (status, body) = if request[..n].starts_with(b"GET /discovery") {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let doc = format!(
                        r#"{{"discovery":{{"session":{{"endpoints":{{"verify":{{"uri":"http://127.0.0.1:{port}/verify"}}}}}}}}}}"#
                    );
                    ("200 OK", doc)
                } else {
                    ("204 No Content", String::new())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let discovery = format!("http://127.0.0.1:{port}/discovery");
        for i in 0..5 {
            // The stub answers 204: the player did not join with this hash.
            assert!(
                has_joined_via(&discovery, &format!("Player{i}"), "00")
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn names_are_what_the_game_accepts() {
        assert!(valid_name("Steve_01"));
        assert!(!valid_name(""));
        assert!(!valid_name("a name"));
        assert!(!valid_name("seventeen_chars_xx"));
    }
}
