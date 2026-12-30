//! The server-list status exchange (vanilla's `ServerStatusPinger`). The handshake asks for
//! the status state. A status request gets the server's JSON answer and an optional Ping times
//! the round trip. No account details are sent.
//!
//! The launcher's server list asks for it when the list or a server's page is shown, never in
//! the background.
use crate::packets::status;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The port a server address without one means.
pub const DEFAULT_PORT: u16 = 25565;

/// The protocol version the handshake names (26.4). A server answers the
/// status of any version.
const PROTOCOL: i32 = crate::PROTOCOL_VERSION;

/// The longest status answer read: room for a 64x64 icon in base64 and a long description.
const MAX_ANSWER: usize = 256 * 1024;

/// The players part of a status answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Players {
    pub online: u64,
    pub max: u64,
}

/// A server-list check with the optional fields a server can leave out.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub protocol: Option<i32>,
    pub players: Option<Players>,
    pub ping: Option<Duration>,
}

/// Query the connected endpoint directly. The handshake names its address
/// and port. A missing or invalid Pong leaves the status information usable.
pub fn probe(mut stream: TcpStream, deadline: Instant) -> Result<Probe, String> {
    let peer = stream.peer_addr().map_err(|e| e.to_string())?;
    let status = query(&mut stream, &peer.ip().to_string(), peer.port(), deadline)?;
    Ok(Probe {
        protocol: protocol_of(&status),
        players: player_counts(&status).ok(),
        ping: ping(&mut stream, deadline),
    })
}

/// The protocol a server advertises in its status, if present.
pub fn protocol_of(status: &serde_json::Value) -> Option<i32> {
    status["version"]["protocol"]
        .as_i64()
        .and_then(|p| i32::try_from(p).ok())
}

/// Time only the Ping and Pong. Both have a fixed shape, so compare the
/// whole frame with the expected echo without allocating a peer-supplied size.
fn ping(stream: &mut TcpStream, deadline: Instant) -> Option<Duration> {
    let ping = status::Ping { time: 1 };
    let request = crate::frame::prefixed(&status::Serverbound::PingRequest(ping.clone()).encode());
    let pong = crate::frame::prefixed(&status::Clientbound::PongResponse(ping).encode());
    let mut reply = vec![0; pong.len()];
    stream.set_write_timeout(Some(left(deadline).ok()?)).ok()?;
    let start = Instant::now();
    stream.write_all(&request).ok()?;
    DeadlineReader { stream, deadline }
        .read_exact(&mut reply)
        .ok()?;
    (reply == pong).then(|| start.elapsed())
}

/// `host`, `host:port` or `[v6]:port` as host and port. SRV records are not looked up.
pub fn split_address(address: &str) -> Option<(String, u16)> {
    let address = address.trim();
    if address.is_empty() {
        return None;
    }
    if let Some(rest) = address.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => DEFAULT_PORT,
            None => return None,
        };
        return Some((host.to_owned(), port));
    }
    match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host.to_owned(), port.parse().ok()?)),
        _ => Some((address.to_owned(), DEFAULT_PORT)),
    }
}

/// Asks `address` for its status within `timeout` -- one deadline for the whole exchange
/// (connect, write, answer), so a server sending slowly cannot hold the call past it -- and
/// returns its player count. The deadline starts once the name is resolved; looking the name
/// (and the address's SRV record, by the caller) up keeps the system resolver's own timeouts.
pub fn players(address: &str, timeout: Duration) -> Result<Players, String> {
    let (host, port) = split_address(address).ok_or("not a server address")?;
    players_at(address, (&host, port), timeout)
}

/// [`players`], connecting to `target` instead: where the address's SRV record leads. The
/// handshake still names the address, as vanilla's status ping does.
pub fn players_at(
    address: &str,
    target: (&str, u16),
    timeout: Duration,
) -> Result<Players, String> {
    let (host, port) = split_address(address).ok_or("not a server address")?;
    let addr = first_address(target)?;
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(24 * 3600));
    let mut stream =
        TcpStream::connect_timeout(&addr, left(deadline)?).map_err(|e| e.to_string())?;
    player_counts(&query(&mut stream, &host, port, deadline)?)
}

fn query(
    stream: &mut TcpStream,
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<serde_json::Value, String> {
    stream
        .set_write_timeout(Some(left(deadline)?))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&request(host, port))
        .map_err(|e| e.to_string())?;
    let json = read_answer(&mut DeadlineReader { stream, deadline })?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

fn first_address(target: (&str, u16)) -> Result<SocketAddr, String> {
    crate::resolve_server_addresses(target.0, target.1)
        .map_err(|e| e.to_string())?
        .into_iter()
        .next()
        .ok_or_else(|| "the name has no address".to_owned())
}

/// What is left until `deadline`, or the exchange is out of time.
fn left(deadline: Instant) -> Result<Duration, String> {
    match deadline.checked_duration_since(Instant::now()) {
        Some(d) if !d.is_zero() => Ok(d),
        _ => Err("no answer in time".into()),
    }
}

/// The socket's reader for a status answer, holding the exchange to one deadline: before every
/// read it sets the read timeout to what is left, so a server trickling a byte at a time cannot
/// stretch the exchange past it (a per-read timeout would allow the whole timeout again for
/// every byte). A read the socket's timeout ends is reported as the deadline passing, not as
/// the OS's error: on Unix that is `WouldBlock`, on Windows `TimedOut`.
struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let timeout =
            left(self.deadline).map_err(|e| io::Error::new(io::ErrorKind::TimedOut, e))?;
        self.stream.set_read_timeout(Some(timeout))?;
        match self.stream.read(buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time"))
            }
            other => other,
        }
    }
}

/// The handshake (next state: status) and the status request, each framed with its length.
pub fn request(host: &str, port: u16) -> Vec<u8> {
    let mut handshake = Vec::new();
    write_varint(&mut handshake, 0x00);
    write_varint(&mut handshake, PROTOCOL);
    write_varint(&mut handshake, host.len() as i32);
    handshake.extend_from_slice(host.as_bytes());
    handshake.extend_from_slice(&port.to_be_bytes());
    write_varint(&mut handshake, 1);
    let mut out = Vec::new();
    write_varint(&mut out, handshake.len() as i32);
    out.extend(handshake);
    // The status request: length 1, packet 0x00.
    out.extend([1, 0x00]);
    out
}

fn write_varint(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        if v & !0x7f == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
}

fn read_varint(r: &mut impl Read) -> Result<i32, String> {
    let mut value = 0u32;
    for i in 0..5 {
        let mut byte = [0];
        r.read_exact(&mut byte).map_err(|e| e.to_string())?;
        value |= u32::from(byte[0] & 0x7f) << (7 * i);
        if byte[0] & 0x80 == 0 {
            return Ok(value as i32);
        }
    }
    Err("a varint longer than 5 bytes".into())
}

/// The status response packet's JSON.
pub fn read_answer(r: &mut impl Read) -> Result<String, String> {
    let length = read_varint(r)?;
    if length <= 0 || length as usize > MAX_ANSWER {
        return Err(format!("a status answer of {length} bytes"));
    }
    let mut packet = vec![0; length as usize];
    r.read_exact(&mut packet).map_err(|e| e.to_string())?;
    let mut body = packet.as_slice();
    if read_varint(&mut body)? != 0x00 {
        return Err("not a status answer".into());
    }
    let text = read_varint(&mut body)?;
    if text < 0 || text as usize != body.len() {
        return Err("a status answer of the wrong length".into());
    }
    String::from_utf8(body.to_vec()).map_err(|e| e.to_string())
}

/// `players.online` and `players.max` from a status answer.
pub fn parse_players(json: &str) -> Result<Players, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    player_counts(&value)
}

fn player_counts(value: &serde_json::Value) -> Result<Players, String> {
    let players = value.get("players").ok_or("no players in the answer")?;
    let field = |k: &str| players.get(k).and_then(serde_json::Value::as_u64);
    Ok(Players {
        online: field("online").ok_or("no players.online")?,
        max: field("max").unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{SocketAddrV6, TcpListener};

    fn answer(json: &str) -> Vec<u8> {
        let mut packet = Vec::new();
        write_varint(&mut packet, 0x00);
        write_varint(&mut packet, json.len() as i32);
        packet.extend_from_slice(json.as_bytes());
        let mut out = Vec::new();
        write_varint(&mut out, packet.len() as i32);
        out.extend(packet);
        out
    }

    #[test]
    fn addresses_split_into_host_and_port() {
        let split = |a| split_address(a);
        assert_eq!(
            split("horizon.bunchy7s.dev"),
            Some(("horizon.bunchy7s.dev".into(), 25565))
        );
        assert_eq!(
            split("example.org:25570"),
            Some(("example.org".into(), 25570))
        );
        assert_eq!(split("[::1]:25566"), Some(("::1".into(), 25566)));
        assert_eq!(split("[::1]"), Some(("::1".into(), 25565)));
        assert_eq!(split("example.org:http"), None);
        assert_eq!(split(" "), None);
    }

    #[test]
    fn scoped_ipv6_status_target_keeps_its_numeric_interface_scope() {
        assert_eq!(
            first_address(("fe80::1%7", 25565)).unwrap(),
            SocketAddr::V6(SocketAddrV6::new("fe80::1".parse().unwrap(), 25565, 0, 7,))
        );
    }

    #[test]
    fn varints_are_vanillas() {
        for (value, bytes) in [
            (0, vec![0x00]),
            (127, vec![0x7f]),
            (128, vec![0x80, 0x01]),
            (25565, vec![0xdd, 0xc7, 0x01]),
            (-1, vec![0xff, 0xff, 0xff, 0xff, 0x0f]),
        ] {
            let mut out = Vec::new();
            write_varint(&mut out, value);
            assert_eq!(out, bytes, "{value}");
            assert_eq!(read_varint(&mut bytes.as_slice()).unwrap(), value);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_answers_its_player_count() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let expected = request("127.0.0.1", port);
            let mut got = vec![0; expected.len()];
            socket.read_exact(&mut got).unwrap();
            assert_eq!(got, expected);
            let json = r#"{"version":{"name":"26.3","protocol":777},"players":{"max":100,"online":12,"sample":[]},"description":{"text":"Horizon"}}"#;
            socket.write_all(&answer(json)).unwrap();
        });
        let players = players(&format!("127.0.0.1:{port}"), Duration::from_secs(2)).unwrap();
        assert_eq!(
            players,
            Players {
                online: 12,
                max: 100
            }
        );
        server.join().unwrap();
    }

    #[test]
    fn bad_answers_are_refused() {
        assert!(read_answer(&mut [0x00].as_slice()).is_err());
        assert!(read_answer(&mut &answer("{}")[..2]).is_err());
        let mut wrong_id = answer("{}");
        wrong_id[1] = 0x01;
        assert!(read_answer(&mut wrong_id.as_slice()).is_err());
        assert!(parse_players(r#"{"players":{"max":5}}"#).is_err());
        assert!(parse_players("not json").is_err());
        assert_eq!(
            read_answer(&mut answer(r#"{"players":{"online":3}}"#).as_slice()).unwrap(),
            r#"{"players":{"online":3}}"#
        );
        assert_eq!(
            parse_players(r#"{"players":{"online":3}}"#).unwrap(),
            Players { online: 3, max: 0 }
        );
    }

    /// A server that announces a whole answer and then trickles it a byte at a time must not
    /// hold the call past the timeout: the timeout is one deadline for the exchange, not a
    /// fresh allowance for every read. The answer sent is well-formed, so reading it whole
    /// (about 2 s here) would succeed; the call must instead stop at its 200 ms.
    #[test]
    #[ignore = "daily"]
    fn a_trickling_answer_stops_at_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let expected = request("127.0.0.1", port);
            let mut got = vec![0; expected.len()];
            socket.read_exact(&mut got).unwrap();
            assert_eq!(got, expected);
            let json = format!("{:<98}", r#"{"players":{"online":1,"max":2}}"#);
            let wire = answer(&json);
            // The length goes at once; the packet then a byte every 20 ms.
            if socket.write_all(&wire[..1]).is_err() {
                return;
            }
            for byte in &wire[1..] {
                std::thread::sleep(Duration::from_millis(20));
                if socket.write_all(&[*byte]).is_err() {
                    return;
                }
            }
        });
        let started = Instant::now();
        let result = players(&format!("127.0.0.1:{port}"), Duration::from_millis(200));
        let elapsed = started.elapsed();
        assert_eq!(result, Err("no answer in time".to_string()));
        assert!(
            elapsed < Duration::from_secs(1),
            "the call took {elapsed:?}"
        );
        server.join().unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn nobody_listening_fails_within_the_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(players(&format!("127.0.0.1:{port}"), Duration::from_millis(500)).is_err());
    }
}
