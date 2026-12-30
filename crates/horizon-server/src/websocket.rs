//! The server side of a WebSocket (RFC 6455) on a std `TcpStream`, for vanilla's management protocol
//! (`management.rs`): the handshake's accept key, and text frames in and out, over plain TCP or TLS (`Link`).
//! Messages are aggregated up to 64 KiB, as vanilla's `WebSocketFrameAggregator(65536)`; pings get their pong;
//! binary frames are dropped, as vanilla's pipeline only decodes text.

use base64::Engine;
use sha1::{Digest, Sha1};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::TcpStream,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// What `Sec-WebSocket-Accept` answers for a `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    let mut sha = Sha1::new();
    sha.update(key.trim().as_bytes());
    sha.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

/// The longest message read, as vanilla aggregates frames.
const MAX_MESSAGE: usize = 65536;

const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;

/// A connection, plain or TLS, that one thread reads while any thread writes: TLS records are decrypted and
/// encrypted under a short lock, never held while waiting on the network, so a reply or a notification can go
/// out while the reader waits for the next message.
pub enum Link {
    Plain {
        input: Mutex<TcpStream>,
        output: Mutex<TcpStream>,
    },
    Tls(Box<Tls>),
}

pub struct Tls {
    connection: Mutex<rustls::ServerConnection>,
    /// The socket's reading side and the bytes read from it that the TLS session hasn't taken yet.
    input: Mutex<(TcpStream, Vec<u8>)>,
    output: Mutex<TcpStream>,
}

impl Link {
    pub fn plain(stream: &TcpStream) -> io::Result<Self> {
        Ok(Self::Plain {
            input: Mutex::new(stream.try_clone()?),
            output: Mutex::new(stream.try_clone()?),
        })
    }

    /// The server's side of a TLS session on `stream`; the handshake happens on the first read.
    pub fn tls(stream: &TcpStream, config: Arc<rustls::ServerConfig>) -> io::Result<Self> {
        let connection = rustls::ServerConnection::new(config).map_err(io::Error::other)?;
        Ok(Self::Tls(Box::new(Tls {
            connection: Mutex::new(connection),
            input: Mutex::new((stream.try_clone()?, Vec::new())),
            output: Mutex::new(stream.try_clone()?),
        })))
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Plain { input, .. } => input.lock().unwrap().set_read_timeout(timeout),
            Self::Tls(tls) => tls.input.lock().unwrap().0.set_read_timeout(timeout),
        }
    }

    /// Plain bytes, as `Read::read`; 0 once the client closed the connection.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let tls = match self {
            Self::Plain { input, .. } => return input.lock().unwrap().read(buf),
            Self::Tls(tls) => tls,
        };
        let mut input = tls.input.lock().unwrap();
        let (stream, pending) = &mut *input;
        loop {
            {
                let mut connection = tls.connection.lock().unwrap();
                match connection.reader().read(buf) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
                if !pending.is_empty() {
                    let mut rest = &pending[..];
                    let read = connection.read_tls(&mut rest);
                    let taken = pending.len() - rest.len();
                    pending.drain(..taken);
                    read?;
                    let processed = connection.process_new_packets();
                    // The handshake's answers, or the alert that says why it failed.
                    tls.send(&mut connection)?;
                    processed.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    continue;
                }
            }
            let mut raw = [0u8; 16 * 1024];
            let n = stream.read(&mut raw)?;
            if n == 0 {
                return Ok(0);
            }
            pending.extend_from_slice(&raw[..n]);
        }
    }

    pub fn write_all(&self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Plain { output, .. } => {
                let mut output = output.lock().unwrap();
                output.write_all(data)?;
                output.flush()
            }
            Self::Tls(tls) => {
                let mut connection = tls.connection.lock().unwrap();
                // The connection holds back only so much that isn't sent yet, 64 KiB by default.
                let mut rest = data;
                loop {
                    let taken = connection.writer().write(rest)?;
                    tls.send(&mut connection)?;
                    rest = &rest[taken..];
                    if rest.is_empty() {
                        return Ok(());
                    }
                    if taken == 0 {
                        return Err(io::ErrorKind::WriteZero.into());
                    }
                }
            }
        }
    }

    /// Ends the connection (with TLS's close_notify first).
    pub fn shutdown(&self) {
        let output = match self {
            Self::Plain { output, .. } => output,
            Self::Tls(tls) => {
                let mut connection = tls.connection.lock().unwrap();
                connection.send_close_notify();
                let _ = tls.send(&mut connection);
                &tls.output
            }
        };
        let _ = output.lock().unwrap().shutdown(std::net::Shutdown::Both);
    }
}

impl Tls {
    /// Writes out the records the session has ready.
    fn send(&self, connection: &mut rustls::ServerConnection) -> io::Result<()> {
        let mut output = self.output.lock().unwrap();
        while connection.wants_write() {
            connection.write_tls(&mut *output)?;
        }
        output.flush()
    }
}

impl Read for &Link {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Link::read(self, buf)
    }
}

impl Write for &Link {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Link::write_all(self, buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How long an authenticated client may say nothing before its socket is
/// closed: any inbound bytes (a message, a ping, a pong) restart the clock,
/// and the reader pings every [`PING_EVERY`] of that silence, which a real
/// WebSocket client answers with a pong without the application doing
/// anything. So an idle-but-alive client stays connected indefinitely, while
/// one that vanished without a FIN (or stopped answering) gives its thread
/// and its place among the management server's connections back within this
/// long instead of parking them for good. Generous next to the 10 s the
/// upgrade request gets in `management.rs`.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const PING_EVERY: Duration = Duration::from_secs(60);

/// One open WebSocket. Reads come from one thread; any thread may send.
pub struct Socket {
    link: Link,
    reading: Mutex<()>,
    /// The writer echoes this after any replies already queued, never from the reader.
    peer_close: Mutex<Option<Vec<u8>>>,
    /// Serialize the final Close with all writes, including keep-alive frames.
    closed: Mutex<bool>,
    ping_every: Duration,
    idle_timeout: Duration,
    /// When the last inbound bytes arrived.
    last_seen: Mutex<Instant>,
    /// Bytes read from the link past the last message's end, for the next
    /// `read_text` call: a fill reads a chunk whatever the caller asked for.
    incoming: Mutex<VecDeque<u8>>,
}

impl Socket {
    pub fn new(link: Link) -> io::Result<Self> {
        Self::with_timeouts(link, PING_EVERY, IDLE_TIMEOUT)
    }

    /// [`Socket::new`] with the keep-alive ping interval and idle timeout
    /// given (tests use short ones).
    pub(crate) fn with_timeouts(
        link: Link,
        ping_every: Duration,
        idle_timeout: Duration,
    ) -> io::Result<Self> {
        let ping_every = if ping_every.is_zero() {
            idle_timeout
        } else {
            ping_every
        };
        link.set_read_timeout(Some(ping_every))?;
        Ok(Self {
            link,
            reading: Mutex::new(()),
            peer_close: Mutex::new(None),
            closed: Mutex::new(false),
            ping_every,
            idle_timeout,
            last_seen: Mutex::new(Instant::now()),
            incoming: Mutex::new(VecDeque::new()),
        })
    }

    /// Read `pending`'s bytes (then more from the link) into `out`; an EOF
    /// first is [`io::ErrorKind::UnexpectedEof`], as `read_exact` reports.
    fn read_exact(
        &self,
        pending: &mut VecDeque<u8>,
        next_ping: &mut Instant,
        out: &mut [u8],
    ) -> io::Result<()> {
        let mut filled = 0;
        while filled < out.len() {
            if pending.is_empty() && self.fill(pending, next_ping)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the client closed the connection",
                ));
            }
            let taken = pending.len().min(out.len() - filled);
            for slot in &mut out[filled..filled + taken] {
                *slot = pending.pop_front().unwrap();
            }
            filled += taken;
        }
        Ok(())
    }

    /// Top `pending` up from the link, waiting at most until the next
    /// keep-alive ping is due or the idle timeout runs out, whichever is
    /// first: a wait that expires pings the client (and waits again), unless
    /// the client has now been silent for the whole idle timeout, which is a
    /// [`io::ErrorKind::TimedOut`] error for the caller to close on. Any
    /// bytes restart both clocks. 0 once the client closed the connection.
    /// Bytes the client sent while the caller was processing the previous
    /// message are queued on the link, not yet read, so an overdue deadline
    /// still gets one bounded read before it is declared: only a read that
    /// finds nothing times out.
    fn fill(&self, pending: &mut VecDeque<u8>, next_ping: &mut Instant) -> io::Result<usize> {
        loop {
            let now = Instant::now();
            let last_seen = *self.last_seen.lock().unwrap();
            let idle_deadline = last_seen + self.idle_timeout;
            let overdue = now >= idle_deadline;
            if !overdue && now >= *next_ping {
                self.send(PING, &[])?;
                *next_ping = now + self.ping_every;
                continue;
            }
            let wait = if overdue {
                Duration::from_millis(1)
            } else {
                (*next_ping)
                    .min(idle_deadline)
                    .saturating_duration_since(now)
            };
            if wait.is_zero() {
                continue;
            }
            self.link.set_read_timeout(Some(wait))?;
            let mut buf = [0u8; 16 * 1024];
            match self.link.read(&mut buf) {
                Ok(0) => return Ok(0),
                Ok(n) => {
                    pending.extend(&buf[..n]);
                    let seen = Instant::now();
                    *self.last_seen.lock().unwrap() = seen;
                    *next_ping = seen + self.ping_every;
                    return Ok(n);
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    if Instant::now() >= *self.last_seen.lock().unwrap() + self.idle_timeout {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the client has been idle too long",
                        ));
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// The next text message, or `None` once the client closed the socket.
    /// A client silent for [`Socket::new`]'s idle timeout is a
    /// [`io::ErrorKind::TimedOut`] error instead.
    pub fn read_text(&self) -> io::Result<Option<String>> {
        let _reading = self.reading.lock().unwrap();
        let mut incoming = self.incoming.lock().unwrap();
        let pending: &mut VecDeque<u8> = &mut incoming;
        let mut next_ping = *self.last_seen.lock().unwrap() + self.ping_every;
        let mut message = Vec::new();
        let mut text = false;
        loop {
            let mut head = [0u8; 2];
            if let Err(e) = self.read_exact(pending, &mut next_ping, &mut head) {
                return if e.kind() == io::ErrorKind::UnexpectedEof {
                    Ok(None)
                } else {
                    Err(e)
                };
            }
            let (fin, opcode) = (head[0] & 0x80 != 0, head[0] & 0x0f);
            if head[1] & 0x80 == 0 {
                return Err(invalid("a client's frame must be masked"));
            }
            let length = match head[1] & 0x7f {
                126 => {
                    let mut b = [0u8; 2];
                    self.read_exact(pending, &mut next_ping, &mut b)?;
                    u64::from(u16::from_be_bytes(b))
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.read_exact(pending, &mut next_ping, &mut b)?;
                    u64::from_be_bytes(b)
                }
                n => u64::from(n),
            };
            // RFC 6455 5.5: a control frame (close, ping, pong) comes whole, with at most 125
            // bytes, as Netty's decoder that vanilla uses insists.
            if opcode >= 8 && (!fin || length > 125) {
                return Err(invalid(
                    "a control frame must be whole and at most 125 bytes",
                ));
            }
            if length > MAX_MESSAGE as u64 || message.len() + length as usize > MAX_MESSAGE {
                return Err(invalid("the message is longer than 65536 bytes"));
            }
            let mut mask = [0u8; 4];
            self.read_exact(pending, &mut next_ping, &mut mask)?;
            let mut payload = vec![0u8; length as usize];
            self.read_exact(pending, &mut next_ping, &mut payload)?;
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
            match opcode {
                CLOSE => {
                    payload.truncate(2);
                    *self.peer_close.lock().unwrap() = Some(payload);
                    return Ok(None);
                }
                PING => self.send(0x0a, &payload)?,
                0x0a => {}
                0..=2 => {
                    if opcode != 0 {
                        message.clear();
                        text = opcode == TEXT;
                    }
                    message.extend_from_slice(&payload);
                    if fin && text {
                        return String::from_utf8(message)
                            .map(Some)
                            .map_err(|_| invalid("a text message must be UTF-8"));
                    }
                    if fin {
                        message = Vec::new();
                    }
                }
                _ => return Err(invalid("unknown frame opcode")),
            }
        }
    }

    pub fn send_text(&self, text: &str) -> io::Result<()> {
        self.send(TEXT, text.as_bytes())
    }

    /// Closes with a status code (1000: normal).
    pub fn close(&self, code: u16) {
        let echo = self.peer_close.lock().unwrap().take();
        let _ = self.send(CLOSE, echo.as_deref().unwrap_or(&code.to_be_bytes()));
        self.link.shutdown();
    }

    fn send(&self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            n @ 0..=125 => frame.push(n as u8),
            n @ 126..=0xffff => {
                frame.push(126);
                frame.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                frame.push(127);
                frame.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(payload);
        let mut closed = self.closed.lock().unwrap();
        if *closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        *closed = opcode == CLOSE;
        self.link.write_all(&frame)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accept_key_is_the_rfcs() {
        // RFC 6455, section 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    /// A client's frame: masked, as browsers send them.
    fn frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1u8, 2, 3, 4];
        let mut f = vec![if fin { 0x80 } else { 0 } | opcode];
        if payload.len() < 126 {
            f.push(0x80 | payload.len() as u8);
        } else {
            f.push(0x80 | 126);
            f.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        f
    }

    /// Longer than the 64 KiB rustls holds back for a connection by default.
    #[test]
    fn a_long_message_goes_whole_over_tls() {
        use crate::management_tls as tls;
        let dir = std::env::temp_dir().join(format!("horizon-wss-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let password = tls::generate(&dir, "").unwrap();
        let server = tls::load(&dir, tls::GENERATED, &password).unwrap();
        let store = std::fs::read(dir.join(tls::GENERATED)).unwrap();
        let store = p12_keystore::KeyStore::from_pkcs12(&store, &password).unwrap();
        let certificate = &store.private_key_chain().unwrap().1.chain()[0];
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate.as_der().to_vec().into()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let long = "x".repeat(300_000);
        let sent = long.clone();
        let sending = std::thread::spawn(move || {
            let link = Link::tls(&listener.accept().unwrap().0, server.config).unwrap();
            let socket = Socket::new(link).unwrap();
            assert_eq!(socket.read_text().unwrap().as_deref(), Some("list"));
            socket.send_text(&sent)
        });
        let client =
            rustls::ClientConnection::new(Arc::new(client), "localhost".try_into().unwrap())
                .unwrap();
        let mut stream = rustls::StreamOwned::new(client, stream);
        stream.write_all(&frame(true, TEXT, b"list")).unwrap();
        let mut head = [0; 10];
        stream.read_exact(&mut head).unwrap();
        assert_eq!(head[..2], [0x80 | TEXT, 127]);
        assert_eq!(head[2..], (long.len() as u64).to_be_bytes());
        let mut body = vec![0; long.len()];
        let whole = stream.read_exact(&mut body);
        sending.join().unwrap().unwrap();
        whole.unwrap();
        assert!(body == long.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn messages_come_whole_and_pings_get_pongs() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let socket = Socket::new(Link::plain(&listener.accept().unwrap().0).unwrap()).unwrap();
        let long = "x".repeat(300);
        let mut sent = frame(false, TEXT, b"{\"a\":");
        sent.extend(frame(true, PING, b"hi"));
        sent.extend(frame(true, 0, b"1}"));
        sent.extend(frame(true, 2, b"binary is dropped"));
        sent.extend(frame(true, TEXT, long.as_bytes()));
        sent.extend(frame(true, CLOSE, &1000u16.to_be_bytes()));
        client.write_all(&sent).unwrap();
        assert_eq!(socket.read_text().unwrap().as_deref(), Some("{\"a\":1}"));
        assert_eq!(socket.read_text().unwrap(), Some(long));
        assert_eq!(socket.read_text().unwrap(), None);
        // A pipelined Close must follow the outstanding reply and be the final frame.
        socket.send_text("ok").unwrap();
        socket.close(1001);
        assert!(socket.send_text("late").is_err());
        assert_eq!(server_frame(&mut client), (0x0a, b"hi".to_vec()));
        assert_eq!(server_frame(&mut client), (TEXT, b"ok".to_vec()));
        assert_eq!(server_frame(&mut client), (CLOSE, vec![0x03, 0xe8]));
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    #[ignore = "daily"]
    fn control_frames_must_be_whole_and_short() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        for (sent, ok) in [
            (frame(true, PING, &[7; 125]), true),
            (frame(true, PING, &[7; 126]), false),
            (frame(false, PING, b"hi"), false),
            (frame(false, CLOSE, &1000u16.to_be_bytes()), false),
        ] {
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let socket = Socket::new(Link::plain(&listener.accept().unwrap().0).unwrap()).unwrap();
            client.write_all(&sent).unwrap();
            client.write_all(&frame(true, TEXT, b"after")).unwrap();
            let read = socket.read_text();
            assert_eq!(read.is_ok(), ok, "{:?}", &sent[..2]);
            if ok {
                assert_eq!(read.unwrap().as_deref(), Some("after"));
            }
        }
    }

    /// A server frame of at most 125 bytes, as `Socket::send` writes pings and pongs.
    fn server_frame(client: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        client.read_exact(&mut head).unwrap();
        let mut payload = vec![0u8; (head[1] & 0x7f) as usize];
        client.read_exact(&mut payload).unwrap();
        (head[0] & 0x0f, payload)
    }

    #[test]
    #[ignore = "daily"]
    fn a_silent_client_times_out_instead_of_parking_the_reader() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let socket = Socket::with_timeouts(
            Link::plain(&listener.accept().unwrap().0).unwrap(),
            Duration::from_millis(50),
            Duration::from_millis(200),
        )
        .unwrap();
        let started = Instant::now();
        let error = socket.read_text().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
        // The reader pinged the client while waiting for it.
        assert_eq!(server_frame(&mut client), (PING, Vec::new()));
    }

    #[test]
    #[ignore = "daily"]
    fn a_frame_queued_while_processing_is_not_idle() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let socket = Socket::with_timeouts(
            Link::plain(&listener.accept().unwrap().0).unwrap(),
            Duration::from_millis(50),
            Duration::from_millis(200),
        )
        .unwrap();
        client.write_all(&frame(true, TEXT, b"queued")).unwrap();
        // The caller comes back for the next message only after the idle
        // timeout: the frame was queued on the link meanwhile, so it counts
        // as activity instead of a timeout.
        std::thread::sleep(Duration::from_millis(350));
        assert_eq!(socket.read_text().unwrap().as_deref(), Some("queued"));
    }

    #[test]
    #[ignore = "daily"]
    fn pongs_keep_an_idle_client_alive_past_the_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let socket = Arc::new(
            Socket::with_timeouts(
                Link::plain(&listener.accept().unwrap().0).unwrap(),
                Duration::from_millis(50),
                Duration::from_millis(400),
            )
            .unwrap(),
        );
        let reader = {
            let socket = socket.clone();
            std::thread::spawn(move || socket.read_text())
        };
        // Twelve ping/pong rounds take at least 12 * 50 ms of silence each
        // restarted: longer than the 400 ms timeout a silent client gets.
        for _ in 0..12 {
            assert_eq!(server_frame(&mut client), (PING, Vec::new()));
            client.write_all(&frame(true, 0x0a, b"")).unwrap();
        }
        client.write_all(&frame(true, TEXT, b"alive")).unwrap();
        assert_eq!(reader.join().unwrap().unwrap().as_deref(), Some("alive"));
    }

    #[test]
    #[ignore = "daily"]
    fn unmasked_and_oversized_frames_are_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let socket = Socket::new(Link::plain(&listener.accept().unwrap().0).unwrap()).unwrap();
        client.write_all(&[0x81, 2, b'h', b'i']).unwrap();
        assert!(socket.read_text().is_err());
        let mut big = vec![0x81, 0x80 | 127];
        big.extend_from_slice(&(MAX_MESSAGE as u64 + 1).to_be_bytes());
        client.write_all(&big).unwrap();
        assert!(socket.read_text().is_err());
    }
}
