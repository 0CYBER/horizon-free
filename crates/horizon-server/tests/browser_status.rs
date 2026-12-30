//! Exercise the example through TLS and WSS against local status-only endpoints.

#[path = "../examples/browser_status/gateway.rs"]
mod gateway;

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use gateway::Gateway;
use horizon_platform::protocol::{
    PROTOCOL_VERSION,
    connection::Connection,
    packets::{handshake, status},
};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned, pki_types::PrivatePkcs8KeyDer,
};
use serde_json::{Value, json};
use tungstenite::{HandshakeError, Message, client::IntoClientRequest};

struct Browser {
    gateway: Gateway,
    tls: Arc<ClientConfig>,
    listener: TcpListener,
}

impl Browser {
    fn new(entries: &[String]) -> Self {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let tls = ClientConfig::builder_with_provider(gateway::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let gateway = Gateway::new(
            cert.der().clone(),
            PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
            entries.iter().cloned(),
        )
        .unwrap();
        Self {
            gateway,
            tls: Arc::new(tls),
            listener: listen(),
        }
    }

    fn exchange<T>(
        &self,
        request: impl FnOnce(SocketAddr, StreamOwned<ClientConnection, TcpStream>) -> T,
    ) -> T {
        // Keep the socket open until the gateway thread ends, or its last
        // write can fail against a client that has already hung up.
        let mut open = None;
        thread::scope(|scope| {
            scope.spawn(|| {
                self.gateway
                    .serve(self.listener.accept().unwrap().0)
                    .unwrap();
            });
            let addr = self.listener.local_addr().unwrap();
            let client = ClientConnection::new(self.tls.clone(), addr.ip().into()).unwrap();
            let tcp = TcpStream::connect(addr).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            open = Some(tcp.try_clone().unwrap());
            request(addr, StreamOwned::new(client, tcp))
        })
    }

    fn with_socket<T>(
        &self,
        check: impl FnOnce(&mut tungstenite::WebSocket<StreamOwned<ClientConnection, TcpStream>>) -> T,
    ) -> T {
        self.exchange(|addr, stream| {
            let mut request = format!("wss://{addr}/status")
                .into_client_request()
                .unwrap();
            request
                .headers_mut()
                .insert("origin", format!("https://{addr}").parse().unwrap());
            let (mut socket, _) = tungstenite::client(request, stream).unwrap();
            check(&mut socket)
        })
    }

    fn query(&self, command: &str) -> Value {
        self.with_socket(|socket| {
            socket.send(Message::text(command.to_owned())).unwrap();
            serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
        })
    }
}

fn listen() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
}

fn serve_status(listener: TcpListener, online: u32) -> thread::JoinHandle<()> {
    let reply = json!({"description": "local fixture", "players": {"online": online, "max": 8}});
    serve_reply(listener, reply, |_| {})
}

fn serve_reply(
    listener: TcpListener,
    reply: Value,
    after_status: impl FnOnce(&mut Connection) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut conn = Connection::from_stream(listener.accept().unwrap().0).unwrap();
        conn.reader
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let (id, body) = conn.recv().unwrap();
        let hello = handshake::decode_intention(id, &body, 255).unwrap();
        assert_eq!(hello.intent, handshake::STATUS);
        assert_eq!(hello.protocol, PROTOCOL_VERSION);
        assert_eq!(hello.host, "127.0.0.1");
        assert_eq!(hello.port, listener.local_addr().unwrap().port());
        let (id, body) = conn.recv().unwrap();
        assert!(matches!(
            status::Serverbound::decode(id, &body).unwrap(),
            status::Serverbound::StatusRequest(_)
        ));
        conn.send(
            &status::Clientbound::StatusResponse(status::StatusResponse {
                json: reply.to_string(),
            })
            .encode(),
        )
        .unwrap();
        after_status(&mut conn);
    })
}

fn read_ping(conn: &mut Connection) -> status::Ping {
    let (id, body) = conn.recv().unwrap();
    let status::Serverbound::PingRequest(ping) = status::Serverbound::decode(id, &body).unwrap()
    else {
        panic!("expected a status ping");
    };
    ping
}

#[test]
fn the_selected_server_supplies_counts_only() {
    let a = listen();
    let b = listen();
    let browser = Browser::new(&[
        format!("a={}", a.local_addr().unwrap().port()),
        format!("b={}", b.local_addr().unwrap().port()),
    ]);
    assert_eq!(browser.query("list"), json!({"servers": ["a", "b"]}));
    let a = serve_status(a, 2);
    let b = serve_status(b, 5);
    assert_eq!(browser.query("status b"), json!({"online": 5, "max": 8}));
    assert_eq!(browser.query("status a"), json!({"online": 2, "max": 8}));
    a.join().unwrap();
    b.join().unwrap();
}

#[test]
fn a_probe_checks_the_selected_protocol_even_without_player_counts() {
    let unused = listen();
    let server = listen();
    let browser = Browser::new(&[
        format!("first={}", unused.local_addr().unwrap().port()),
        format!("world={}", server.local_addr().unwrap().port()),
    ]);
    let status = json!({
        "version": {"name": "private name", "protocol": PROTOCOL_VERSION},
        "description": "private text",
    });
    let server = serve_reply(server, status, |conn| {
        let ping = read_ping(conn);
        conn.send(&status::Clientbound::PongResponse(ping).encode())
            .unwrap();
    });
    let mut reply = browser.query("probe world");
    assert!(
        reply
            .as_object_mut()
            .unwrap()
            .remove("pingUs")
            .unwrap()
            .is_u64()
    );
    assert_eq!(
        reply,
        json!({"protocol": PROTOCOL_VERSION, "expected": PROTOCOL_VERSION, "matches": true})
    );
    server.join().unwrap();
    unused.set_nonblocking(true).unwrap();
    assert_eq!(
        unused.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_mismatched_protocol_and_wrong_echo_do_not_look_ready() {
    let server = listen();
    let browser = Browser::new(&[format!("old={}", server.local_addr().unwrap().port())]);
    let status = json!({
        "version": {"protocol": -1},
        "players": {"online": 2, "max": 8, "sample": [{"name": "private player"}]},
    });
    let server = serve_reply(server, status, |conn| {
        let mut ping = read_ping(conn);
        ping.time ^= 1;
        conn.send(&status::Clientbound::PongResponse(ping).encode())
            .unwrap();
    });
    assert_eq!(
        browser.query("probe old"),
        json!({"protocol": -1, "expected": PROTOCOL_VERSION, "matches": false, "online": 2, "max": 8})
    );
    server.join().unwrap();
}

#[test]
fn a_missing_pong_cannot_extend_the_browser_deadline() {
    let server = listen();
    let browser = Browser::new(&[format!("quiet={}", server.local_addr().unwrap().port())]);
    let server = serve_reply(
        server,
        json!({"players": {"online": 1, "max": 12}}),
        |conn| {
            read_ping(conn);
            // Withhold the Pong until the gateway closes its connection.
            assert!(conn.recv().is_err());
        },
    );
    let start = Instant::now();
    let reply = browser
        .gateway
        .reply("probe quiet", start + Duration::from_millis(300));
    assert!(start.elapsed() < Duration::from_millis(1500));
    assert_eq!(
        reply,
        json!({"protocol": null, "expected": PROTOCOL_VERSION, "matches": null, "online": 1, "max": 12})
    );
    server.join().unwrap();
}

#[test]
fn an_address_cannot_select_an_unlisted_server() {
    let other = listen();
    let browser = Browser::new(&["local=25565".into()]);
    for action in ["status", "probe"] {
        let query = format!("{action} {}", other.local_addr().unwrap());
        assert_eq!(browser.query(&query), json!({"error": "Unknown server"}));
    }
    other.set_nonblocking(true).unwrap();
    assert_eq!(
        other.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn only_the_local_page_can_upgrade_to_websocket() {
    let browser = Browser::new(&["local=25565".into()]);
    browser.exchange(|addr, stream| {
        let mut request = format!("wss://{addr}/status")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("origin", "https://example.invalid".parse().unwrap());
        match tungstenite::client(request, stream) {
            Err(HandshakeError::Failure(tungstenite::Error::Http(response))) => {
                assert_eq!(response.status(), 403);
            }
            _ => panic!("expected the gateway to refuse this origin"),
        }
    });
}

#[test]
fn an_expired_command_never_opens_the_status_connection() {
    let target = listen();
    let browser = Browser::new(&[format!("local={}", target.local_addr().unwrap().port())]);
    for command in ["status local", "probe local"] {
        let reply = browser.gateway.reply(command, Instant::now());
        assert!(reply.get("error").is_some());
    }
    target.set_nonblocking(true).unwrap();
    assert_eq!(
        target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_late_command_cannot_start_a_fresh_two_second_wait() {
    // The local TCP connection succeeds, but nobody sends a status packet.
    let target = listen();
    let browser = Browser::new(&[format!("quiet={}", target.local_addr().unwrap().port())]);
    let start = Instant::now();
    let reply = browser
        .gateway
        .reply("status quiet", start + Duration::from_millis(50));
    assert!(reply.get("error").is_some());
    // Leave ample room for the test runner and kernel timeout granularity.
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn control_frames_leave_the_command_slot_open() {
    let browser = Browser::new(&["local=25565".into()]);
    browser.with_socket(|socket| {
        socket.send(Message::Ping(vec![7].into())).unwrap();
        assert_eq!(socket.read().unwrap(), Message::Pong(vec![7].into()));
        socket.send(Message::Pong(vec![8].into())).unwrap();
        socket.send(Message::text("list")).unwrap();
        let reply: Value = serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(reply, json!({"servers":["local"]}));
        assert!(matches!(socket.read().unwrap(), Message::Close(_)));
    });
}

#[test]
fn binary_data_is_never_a_command() {
    let browser = Browser::new(&["local=25565".into()]);
    browser.with_socket(|socket| {
        socket.send(Message::binary(b"list".to_vec())).unwrap();
        assert!(matches!(socket.read().unwrap(), Message::Close(_)));
    });
}
