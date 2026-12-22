//! Handshake state: ClientIntentionPacket.
use crate::{
    buf::{StrN, UShort, VarInt},
    packet, packet_enum,
};

/// ClientIntent ids.
pub const STATUS: i32 = 1;
pub const LOGIN: i32 = 2;
pub const TRANSFER: i32 = 3;

packet!(Intention {
    protocol: i32 => VarInt,
    host: String => StrN<1024>,
    port: u16 => UShort,
    intent: i32 => VarInt,
});

packet_enum!(Serverbound, crate::ids::handshake::serverbound { Intention(Intention) = INTENTION });

/// The host limit a server behind a proxy reads the handshake with: `Short.MAX_VALUE`, as Paper does with proxy
/// forwarding on, for the data a proxy puts after the host (Floodgate's). [`Intention`]'s own codec has vanilla's
/// 1024 (26.4 and 26.4.1 alike).
pub const PROXY_HOST_LIMIT: usize = 32767;

/// The reserved host-query key that carries a connection id (26.4's
/// `_id`, matched against the server's `allowed-connection-ids`).
pub const CONNECTION_ID_KEY: &str = "_id";

/// Decodes one `percent-encoded` query component; malformed `%` escapes and
/// invalid UTF-8 are errors.
fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let Some(hex) = bytes.get(i + 1..i + 3) else {
                return Err("truncated percent-encoding in host query".into());
            };
            let hex =
                std::str::from_utf8(hex).map_err(|_| "invalid percent-encoding".to_owned())?;
            let byte = u8::from_str_radix(hex, 16)
                .map_err(|_| "invalid percent-encoding in host query".to_owned())?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "host query is not UTF-8".into())
}

/// Encodes one query component with URI percent-encoding (unreserved characters
/// stay; everything else is UTF-8 bytes as `%XX`).
pub fn encode_query_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Parses the `key=value&...` query part of an intention host (without the
/// leading `?`). Keys and values are percent-decoded; malformed escapes,
/// invalid UTF-8 and control characters are refused. Unknown keys are kept.
pub fn parse_host_query(query: &str) -> Result<Vec<(String, String)>, String> {
    let mut params = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key)?;
        let value = percent_decode(raw_value)?;
        if key.chars().any(char::is_control) || value.chars().any(char::is_control) {
            return Err("control character in host query".into());
        }
        params.push((key, value));
    }
    Ok(params)
}

/// The `_id` value of an intention host's query, when it carries a well-formed
/// one. A proxy's NUL-separated suffix is ignored, as for [`decode_intention`].
pub fn connection_id(host: &str) -> Option<String> {
    let host = host.split('\0').next().unwrap_or_default();
    let (_, query) = host.split_once('?')?;
    parse_host_query(query)
        .ok()?
        .into_iter()
        .rev()
        .find(|(key, _)| key == CONNECTION_ID_KEY)
        .map(|(_, value)| value)
}

/// The handshake with its host read up to `host_limit` characters; anything but an intention, or bytes left
/// over, is an error.
pub fn decode_intention(id: i32, payload: &[u8], host_limit: usize) -> crate::Result<Intention> {
    if id != crate::ids::handshake::serverbound::INTENTION {
        return Err(crate::Error::new(format!(
            "expected a handshake, got packet {id}"
        )));
    }
    let mut r = crate::buf::Reader::new(payload);
    let intention = Intention {
        protocol: r.varint()?,
        host: r.string(host_limit)?,
        port: r.u16()?,
        intent: r.varint()?,
    };
    if r.remaining() != 0 {
        return Err(crate::Error::new(format!(
            "packet {id} (Serverbound) was larger than expected: {} extra bytes",
            r.remaining()
        )));
    }
    Ok(intention)
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.

// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intention_bytes() {
        let p = Serverbound::Intention(Intention {
            protocol: 777,
            host: "localhost".into(),
            port: 25565,
            intent: LOGIN,
        });
        let body = p.encode();
        assert_eq!(body[0], 0);
        assert_eq!(&body[1..3], &[0x89, 0x06]);
        assert_eq!(&body[body.len() - 3..], &[0x63, 0xdd, 2]);
        crate::packets::round_trip(p, Serverbound::encode, Serverbound::decode);
    }

    #[test]
    fn a_host_of_1024_characters_is_vanillas_limit() {
        let intention = |n: usize| {
            Serverbound::Intention(Intention {
                protocol: 779,
                host: "a".repeat(n),
                port: 25565,
                intent: LOGIN,
            })
            .encode()
        };
        let at = intention(1024);
        assert!(Serverbound::decode(at[0].into(), &at[1..]).is_ok());
        let over = intention(1025);
        assert!(Serverbound::decode(over[0].into(), &over[1..]).is_err());
    }

    #[test]
    fn a_proxy_host_may_be_longer_than_vanillas() {
        let long = "a".repeat(PROXY_HOST_LIMIT);
        let p = Intention {
            protocol: 777,
            host: long,
            port: 25565,
            intent: LOGIN,
        };
        let body = Serverbound::Intention(p.clone()).encode();
        let (id, payload) = (i32::from(body[0]), &body[1..]);
        assert!(
            Serverbound::decode(id, payload).is_err(),
            "vanilla's limit is 1024"
        );
        assert_eq!(decode_intention(id, payload, PROXY_HOST_LIMIT).unwrap(), p);
        assert!(decode_intention(id, payload, 1024).is_err());
        let over = Serverbound::Intention(Intention {
            host: "a".repeat(PROXY_HOST_LIMIT + 1),
            ..p
        })
        .encode();
        assert!(decode_intention(id, &over[1..], PROXY_HOST_LIMIT).is_err());
    }

    #[test]
    fn connection_id_query_round_trips_and_refuses_malformed() {
        assert_eq!(
            connection_id("play.example?_id=my%20id&_o=a%3A1"),
            Some("my id".into())
        );
        assert_eq!(connection_id("play.example"), None);
        assert_eq!(connection_id("play.example?_id=x%00y"), None);
        assert_eq!(connection_id("play.example?_id=%zz"), None);
        assert_eq!(encode_query_component("a b&c/d"), "a%20b%26c%2Fd");
        let host = format!("play.example?_id={}", encode_query_component("a b"));
        assert_eq!(connection_id(&host).as_deref(), Some("a b"));
    }
}
