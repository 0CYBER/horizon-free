//! One local HTTPS page, one WSS request per connection. Only the server-list
//! packets go out to a configured port. No browser bytes go on that wire.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_platform::protocol::{PROTOCOL_VERSION, server_status};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use tungstenite::handshake::{machine::TryParse, server};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Gateway {
    ports: BTreeMap<String, u16>,
    tls: Arc<ServerConfig>,
}

// The same TLS backend as the server's management listener. Both ring and
// aws-lc may be enabled in a workspace build, so select one explicitly.
#[expect(deprecated, reason = "The server enables the ring TLS provider")]
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Gateway {
    pub fn new(
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
        entries: impl Iterator<Item = String>,
    ) -> Result<Self> {
        let mut ports = BTreeMap::new();
        for entry in entries {
            let (name, port) = entry.split_once('=').ok_or("Expected NAME=PORT")?;
            if !(1..=32).contains(&name.len())
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err(
                    "Use 1–32 letters, digits, underscores or hyphens per server name".into(),
                );
            }
            let port = port.parse::<u16>()?;
            if port == 0 || ports.insert(name.to_owned(), port).is_some() {
                return Err("Server names must be unique and ports nonzero".into());
            }
        }
        if !(1..=32).contains(&ports.len()) {
            return Err("Configure between 1 and 32 local servers".into());
        }
        let tls = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?;
        Ok(Self {
            ports,
            tls: Arc::new(tls),
        })
    }

    pub(super) fn reply(&self, command: &str, deadline: Instant) -> Value {
        if command == "list" {
            return json!({"servers": self.ports.keys().collect::<Vec<_>>()});
        }
        let (action, name) = command.split_once(' ').unwrap_or_default();
        let Some(&port) = self.ports.get(name) else {
            return json!({"error": "Unknown server"});
        };
        // The browser handshake and both directions of the game status
        // exchange share one budget. A late command gets only what remains.
        let deadline = deadline.min(Instant::now() + Duration::from_secs(2));
        match action {
            "probe" => {
                probe(port, deadline).unwrap_or_else(|_| json!({"error": "No status reply"}))
            }
            "status" => {
                let address = format!("127.0.0.1:{port}");
                if let Ok(timeout) = remaining(deadline)
                    && let Ok(players) = server_status::players(&address, timeout)
                {
                    json!({"online": players.online, "max": players.max})
                } else {
                    json!({"error": "No player counts available"})
                }
            }
            _ => json!({"error": "Unknown server"}),
        }
    }

    pub fn serve(&self, tcp: TcpStream) -> Result<()> {
        let host = tcp.local_addr()?.to_string();
        let deadline = Instant::now() + Duration::from_secs(6);
        let peer = Peer { tcp, deadline };
        let mut tls = StreamOwned::new(ServerConnection::new(self.tls.clone())?, peer);
        let request = read_request(&mut tls)?;
        let exact = |name: &str, value: &str| {
            let mut fields = request.headers().get_all(name).iter();
            fields.next().is_some_and(|field| field == value) && fields.next().is_none()
        };
        let route = request.uri().to_string();
        let (kind, body) = match route.as_str() {
            "/" if exact("host", &host) => ("text/html", include_str!("index.html")),
            "/status.js" if exact("host", &host) => ("text/javascript", include_str!("status.js")),
            "/status" if exact("host", &host) && exact("origin", &format!("https://{host}")) => {
                let handshake = server::create_response(&request)?;
                server::write_response(&mut tls, &handshake)?;
                tls.flush()?;
                let config = WebSocketConfig::default()
                    .read_buffer_size(1024)
                    .max_frame_size(Some(128))
                    .max_message_size(Some(128));
                let mut ws = WebSocket::from_raw_socket(&mut tls, Role::Server, Some(config));
                loop {
                    match ws.read()? {
                        // Tungstenite sends its queued Pong on the next read.
                        Message::Ping(_) | Message::Pong(_) => {}
                        Message::Text(command) => {
                            let reply = self.reply(&command, deadline);
                            ws.send(Message::text(reply.to_string()))?;
                            break;
                        }
                        Message::Close(_) | Message::Binary(_) | Message::Frame(_) => break,
                    }
                }
                match ws.close(None) {
                    Ok(()) | Err(tungstenite::Error::ConnectionClosed) => {}
                    Err(error) => return Err(error.into()),
                }
                tls.conn.send_close_notify();
                tls.flush()?;
                return Ok(());
            }
            _ => {
                tls.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                )?;
                tls.conn.send_close_notify();
                tls.flush()?;
                return Ok(());
            }
        };
        write!(
            tls,
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\n\
            Content-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\
            X-Content-Type-Options: nosniff\r\n\
            Content-Security-Policy: default-src 'none'; script-src 'self'; connect-src wss://{host}; frame-ancestors 'none'\r\n\r\n{body}",
            body.len()
        )?;
        tls.conn.send_close_notify();
        tls.flush()?;
        Ok(())
    }
}

/// The selected name never becomes a host, handshake field or payload.
fn probe(port: u16, deadline: Instant) -> Result<Value> {
    let target = (Ipv4Addr::LOCALHOST, port).into();
    let tcp = TcpStream::connect_timeout(&target, remaining(deadline)?)?;
    let status = server_status::probe(tcp, deadline)?;
    let mut reply = json!({
        "protocol": status.protocol,
        "expected": PROTOCOL_VERSION,
        "matches": status.protocol.map(|number| number == PROTOCOL_VERSION),
    });
    if let Some(players) = status.players {
        reply["online"] = json!(players.online);
        reply["max"] = json!(players.max);
    }
    if let Some(ping) = status.ping {
        reply["pingUs"] = json!(ping.as_micros());
    }
    Ok(reply)
}

fn read_request(mut stream: impl Read) -> Result<server::Request> {
    let mut buf = [0; 8192];
    let mut used = 0;
    while used < buf.len() {
        let n = stream.read(&mut buf[used..])?;
        if n == 0 {
            break;
        }
        used += n;
        if let Some((end, request)) = server::Request::try_parse(&buf[..used])? {
            if end != used
                || request.headers().contains_key("transfer-encoding")
                || request.headers().contains_key("content-length")
            {
                return Err("Expected one GET without a body".into());
            }
            return Ok(request);
        }
    }
    Err("Missing or oversized request header".into())
}

/// One deadline covers TLS, HTTP and the WebSocket exchange.
struct Peer {
    tcp: TcpStream,
    deadline: Instant,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|t| !t.is_zero())
        .ok_or(io::ErrorKind::TimedOut.into())
}

impl Read for Peer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(remaining(self.deadline)?))?;
        self.tcp.read(buf)
    }
}

impl Write for Peer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}
