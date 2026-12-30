//! Just enough HTTP/1.1 for the control API on 127.0.0.1 and the web panel (docs/server.md, sections 6 and
//! 8): one request per connection, bodies with a Content-Length. No async runtime and no dependency: a
//! thread per connection is plenty for a CLI, a panel tab and an MCP client.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    time::Duration,
};

/// The largest request body the API takes (a console command, a settings change).
const MAX_BODY: usize = 1 << 20;
/// The longest request line or header line taken.
const MAX_LINE: usize = 8 << 10;

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    /// One `key=value` from the query string, decoded: clients write the comma of `types=join,chat` and a
    /// file name's space as `%2C` and `%20` or `+`.
    pub fn param(&self, key: &str) -> Option<String> {
        self.query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| decoded(v))
    }
}

/// A query value without its `%XX` and `+`; a `%` that starts no escape stays.
fn decoded(value: &str) -> String {
    let hex = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        out.push(match (first, tail) {
            (b'+', _) => b' ',
            (b'%', [high, low, after @ ..]) => match hex(*high).zip(hex(*low)) {
                Some((high, low)) => {
                    rest = after;
                    high << 4 | low
                }
                None => b'%',
            },
            _ => *first,
        });
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A connection a streamed response writes to, plain TCP or TLS.
pub enum Body<'a> {
    Plain(&'a TcpStream),
    Tls(&'a mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>),
}

impl Body<'_> {
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.set_write_timeout(timeout),
            Self::Tls(stream) => stream.get_ref().set_write_timeout(timeout),
        }
    }
}

impl Write for Body<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => (&mut &**stream).write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => (&mut &**stream).flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
    /// Writes the body itself instead of `body`, after the head (a file, a stream of events); the
    /// connection's end ends the body unless it sets a Content-Length.
    pub stream: Option<Box<dyn FnOnce(&mut Body<'_>) + Send>>,
}

impl Response {
    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self::text(status, "application/json", value.to_string())
    }
    pub fn error(status: u16, message: &str) -> Self {
        Self::json(status, &serde_json::json!({ "error": message }))
    }
    pub fn text(status: u16, content_type: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type,
            headers: Vec::new(),
            body: body.into(),
            stream: None,
        }
    }
    /// A file sent as it is read, for a download (`name` is what the browser saves it as).
    pub fn file(path: std::path::PathBuf, name: &str) -> Self {
        let Ok(length) = std::fs::metadata(&path).map(|m| m.len()) else {
            return Self::error(404, "no such file");
        };
        // A quote would end the quoted name, and a line break the header.
        let name = name.replace(|c: char| c.is_control() || matches!(c, '"' | '\\'), "_");
        let mut response = Self::text(200, "application/octet-stream", "")
            .with("Content-Length", length.to_string())
            .with(
                "Content-Disposition",
                format!("attachment; filename=\"{name}\""),
            );
        response.stream = Some(Box::new(move |stream| {
            if let Ok(mut file) = std::fs::File::open(&path) {
                let _ = std::io::copy(&mut file, stream);
            }
        }));
        response
    }
    pub fn with(mut self, header: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((header, value.into()));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Error",
    }
}

/// `read_line` under a limit: more than MAX_LINE without a '\n' is an error
/// (InvalidInput), not a line that grows for as long as the client streams.
fn read_line_bounded(reader: &mut impl BufRead, line: &mut String) -> std::io::Result<usize> {
    let n = reader.by_ref().take(MAX_LINE as u64 + 1).read_line(line)?;
    if n > MAX_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "line too long",
        ));
    }
    Ok(n)
}

/// How long a client has for its whole request (line, headers and body): the per-read timeout alone
/// let one byte every few seconds hold a connection, and its thread, without end.
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(10);

/// Connections a listener serves at once ([`serve`], the management server); past it a new one is
/// closed unanswered.
pub const MAX_OPEN: usize = 64;

/// One of a listener's [`MAX_OPEN`] connections, given back when dropped.
pub struct Slot(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Slot {
    /// A slot of `open`'s, or None when `max` are taken.
    pub fn take(open: &std::sync::Arc<std::sync::atomic::AtomicUsize>, max: usize) -> Option<Self> {
        use std::sync::atomic::Ordering;
        let mut n = open.load(Ordering::Acquire);
        while n < max {
            match open.compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(Self(open.clone())),
                Err(now) => n = now,
            }
        }
        None
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// Fails every read once `until` has passed: one deadline for a whole request.
struct Deadline<R> {
    inner: R,
    until: std::time::Instant,
}
impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if std::time::Instant::now() >= self.until {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.inner.read(buf)
    }
}

/// Reads one request from a connection, plain or TLS (the management protocol's `websocket::Link`),
/// within [`REQUEST_DEADLINE`].
pub fn read_request(stream: impl Read) -> Result<Request, Response> {
    read_request_within(stream, REQUEST_DEADLINE)
}

fn read_request_within(stream: impl Read, deadline: Duration) -> Result<Request, Response> {
    fn bad(m: &str) -> Response {
        Response::error(400, m)
    }
    fn read_line(
        reader: &mut impl BufRead,
        line: &mut String,
        what: &str,
    ) -> Result<usize, Response> {
        read_line_bounded(reader, line).map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidInput {
                bad("line too long")
            } else {
                bad(what)
            }
        })
    }
    let mut reader = BufReader::new(Deadline {
        inner: stream,
        until: std::time::Instant::now() + deadline,
    });
    let mut line = String::new();
    read_line(&mut reader, &mut line, "no request")?;
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        return Err(bad("malformed request line"));
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if read_line(&mut reader, &mut line, "headers")? == 0 || line.trim().is_empty() {
            break;
        }
        if headers.len() > 64 {
            return Err(bad("too many headers"));
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    let length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map_or(Ok(0), |(_, v)| v.parse::<usize>())
        .map_err(|_| bad("bad Content-Length"))?;
    if length > MAX_BODY {
        return Err(Response::error(413, "the body is too large"));
    }
    // Grown as the bytes come, not allocated whole for a Content-Length nobody sends.
    let mut body = Vec::new();
    match reader.take(length as u64).read_to_end(&mut body) {
        Ok(n) if n == length => {}
        _ => return Err(bad("the body is shorter than its Content-Length")),
    }
    Ok(Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body,
    })
}

fn write_response(stream: &mut Body<'_>, mut response: Response) {
    let _ = write_head(&mut *stream, &response);
    if let Some(body) = response.stream.take() {
        body(stream);
        let _ = stream.flush();
    }
}

/// The status line, the headers and `body`: all of a response but its `stream`.
pub fn write_head(mut out: impl Write, response: &Response) -> std::io::Result<()> {
    // A WebSocket upgrade: only the headers the handshake needs, then the socket is the stream's.
    let mut head = if response.status == 101 {
        "HTTP/1.1 101 Switching Protocols\r\n".to_owned()
    } else {
        format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
            response.status,
            reason(response.status),
            response.content_type,
        )
    };
    if response.stream.is_none() && response.status != 101 {
        head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    out.write_all(response.body.as_bytes())?;
    out.flush()
}

/// How long one write to a client may block ([`serve`]). It limits each write, not a whole
/// download: a slow reader that takes its bytes keeps going, one that stops reading is dropped.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Flushes any pending TLS records, optionally sending `close_notify` first.
fn finish_tls(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    close_notify: bool,
) -> std::io::Result<()> {
    if close_notify {
        stream.conn.send_close_notify();
    }
    while stream.conn.wants_write() {
        stream.conn.write_tls(&mut stream.sock)?;
    }
    stream.sock.flush()
}

/// Only the accept loop is joined. Existing requests (including event streams) own their sockets.
#[must_use]
pub struct Listener {
    stop: std::sync::mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Serves `handle` while the returned guard lives, a thread per connection.
pub fn serve(
    listener: TcpListener,
    handle: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> std::io::Result<Listener> {
    serve_with_tls(listener, None, WRITE_TIMEOUT, handle)
}

/// Like [`serve`], over TLS.
pub fn serve_tls(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    handle: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> std::io::Result<Listener> {
    serve_with_tls(listener, Some(tls), WRITE_TIMEOUT, handle)
}

/// [`serve`] with optional TLS and its own per-write timeout.
fn serve_with_tls(
    listener: TcpListener,
    tls: Option<Arc<rustls::ServerConfig>>,
    write_timeout: Duration,
    handle: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> std::io::Result<Listener> {
    use std::sync::mpsc::{RecvTimeoutError, TryRecvError, channel};

    listener.set_nonblocking(true)?;
    let handle = Arc::new(handle);
    let (stop, shutdown) = channel();
    let thread = std::thread::Builder::new()
        .name("api".into())
        .spawn(move || {
            let open = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            while shutdown.try_recv() == Err(TryRecvError::Empty) {
                let Ok((stream, _)) = listener.accept() else {
                    if shutdown.recv_timeout(Duration::from_millis(10))
                        != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                    continue;
                };
                // On some platforms accepted sockets inherit the listener's nonblocking flag.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let Some(slot) = Slot::take(&open, MAX_OPEN) else {
                    continue;
                };
                let handle = handle.clone();
                let tls = tls.clone();
                let _ = std::thread::Builder::new()
                    .name("api-client".into())
                    .spawn(move || {
                        let _slot = slot;
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                        // Without it a client that never reads holds this slot in a write for good.
                        let _ = stream.set_write_timeout(Some(write_timeout));
                        match tls {
                            Some(tls) => {
                                let Ok(connection) = rustls::ServerConnection::new(tls) else {
                                    return;
                                };
                                let mut tls_stream = rustls::StreamOwned::new(connection, stream);
                                let response = match read_request(&mut tls_stream) {
                                    Ok(request) => handle(&request),
                                    Err(response) => {
                                        // Plain HTTP or a broken handshake gets no HTTP reply.
                                        if tls_stream.conn.is_handshaking() {
                                            let _ = finish_tls(&mut tls_stream, false);
                                            return;
                                        }
                                        response
                                    }
                                };
                                write_response(&mut Body::Tls(&mut tls_stream), response);
                                let _ = finish_tls(&mut tls_stream, true);
                            }
                            None => {
                                let response = match read_request(&stream) {
                                    Ok(request) => handle(&request),
                                    Err(response) => response,
                                };
                                write_response(&mut Body::Plain(&stream), response);
                            }
                        }
                    });
            }
        })?;
    Ok(Listener {
        stop,
        thread: Some(thread),
    })
}

/// A client connection to the control API, plain TCP or TLS pinned by SHA-256 fingerprint.
pub enum ClientStream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl ClientStream {
    pub fn connect(
        address: SocketAddr,
        tls_fingerprint: Option<&str>,
        read_timeout: Duration,
    ) -> std::io::Result<Self> {
        let tcp = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
        tcp.set_read_timeout(Some(read_timeout))?;
        match tls_fingerprint {
            Some(fingerprint) => {
                let config = crate::management_tls::client_config_pinned(fingerprint)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
                let server_name = rustls::pki_types::ServerName::from(address.ip());
                let connection = rustls::ClientConnection::new(config, server_name)
                    .map_err(std::io::Error::other)?;
                Ok(Self::Tls(Box::new(rustls::StreamOwned::new(
                    connection, tcp,
                ))))
            }
            None => Ok(Self::Plain(tcp)),
        }
    }
}

impl Read for ClientStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf),
            Self::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for ClientStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buf),
            Self::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

/// One request to `address`, with a bearer token; the status and the body.
pub fn request(
    address: SocketAddr,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    timeout: Duration,
) -> std::io::Result<(u16, String)> {
    request_with_tls(address, None, token, method, path, body, timeout)
}

/// One request to `address`, plain TCP or TLS pinned by SHA-256 fingerprint.
pub fn request_with_tls(
    address: SocketAddr,
    tls_fingerprint: Option<&str>,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    timeout: Duration,
) -> std::io::Result<(u16, String)> {
    let mut stream = ClientStream::connect(address, tls_fingerprint, timeout)?;
    let body = body.map(ToString::to_string).unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    stream.flush()?;
    let mut text = String::new();
    stream.read_to_string(&mut text)?;
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| std::io::Error::other("not an HTTP response"))?;
    Ok((status, body.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out one byte a call, `pause` apart.
    struct Trickle<'a>(&'a [u8], Duration);
    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(self.1);
            let Some((&b, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            if buf.is_empty() {
                return Ok(0);
            }
            buf[0] = b;
            self.0 = rest;
            Ok(1)
        }
    }

    #[test]
    fn query_values_are_decoded() {
        let request = |query: &str| Request {
            method: "GET".into(),
            path: "/".into(),
            query: query.into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        for (query, value) in [
            ("v=join%2Cchat", "join,chat"),
            ("v=my%20old+world.zip", "my old world.zip"),
            ("v=a%2Bb%26c%3D%25", "a+b&c=%"),
            ("v=%C3%A9t%c3%a9", "été"),
            ("v=50%&w=1", "50%"),
            ("v=%zz%4", "%zz%4"),
            ("v=", ""),
        ] {
            assert_eq!(request(query).param("v").as_deref(), Some(value), "{query}");
        }
        assert_eq!(request("w=1").param("v"), None);
    }

    #[test]
    fn a_downloads_name_stays_inside_its_header() {
        let file = std::env::temp_dir().join(format!("horizon-http-name-{}", std::process::id()));
        std::fs::write(&file, "zip").unwrap();
        let response = Response::file(file.clone(), "a\"b\r\nX: 1 é.zip");
        assert!(response.headers.contains(&(
            "Content-Disposition",
            "attachment; filename=\"a_b__X: 1 é.zip\"".into()
        )));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_request_trickled_past_its_deadline_is_refused() {
        let request = b"GET /status HTTP/1.1\r\nHost: x\r\n\r\n";
        let quick = read_request_within(Trickle(request, Duration::ZERO), Duration::from_secs(5));
        assert!(quick.is_ok_and(|r| r.path == "/status"));
        // Each byte well within any per-read timeout, the whole request past its deadline.
        let slow = Trickle(request, Duration::from_millis(20));
        assert!(read_request_within(slow, Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_body_that_never_comes_is_not_allocated_up_front() {
        let request = b"POST /x HTTP/1.1\r\nContent-Length: 1000000\r\n\r\nabc";
        assert!(read_request(&request[..]).is_err_and(|r| r.status == 400));
    }

    #[test]
    fn slots_cap_open_connections_and_come_back() {
        let open = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let taken: Vec<_> = (0..3).filter_map(|_| Slot::take(&open, 2)).collect();
        assert_eq!(taken.len(), 2);
        drop(taken);
        assert!(Slot::take(&open, 2).is_some());
    }

    #[test]
    fn a_client_that_never_reads_its_body_gives_the_connection_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let done = std::sync::Mutex::new(done);
        let _listener = serve_with_tls(listener, None, Duration::from_millis(300), move |_| {
            let done = done.lock().unwrap().clone();
            let mut response = Response::text(200, "application/octet-stream", "");
            response.stream = Some(Box::new(move |stream| {
                // Far more than the loopback buffers of both ends hold.
                let chunk = vec![0u8; 1 << 20];
                let ended = (0..256).try_for_each(|_| stream.write_all(&chunk));
                let _ = done.send(ended.is_err());
            }));
            response
        })
        .unwrap();
        let mut client = TcpStream::connect(address).unwrap();
        client
            .write_all(b"GET /font HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        // The client keeps the socket open and reads nothing.
        let gave_up = finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the handler is still blocked in a write");
        assert!(gave_up, "the whole body went into a client that never read");
        drop(client);
    }

    #[test]
    #[ignore = "daily"]
    fn round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let _listener = serve(listener, |r| {
            Response::json(
                200,
                &serde_json::json!({
                    "method": r.method,
                    "path": r.path,
                    "since": r.param("since"),
                    "auth": r.header("authorization"),
                    "body": String::from_utf8_lossy(&r.body),
                }),
            )
        })
        .unwrap();
        let (status, body) = request(
            address,
            "t0k",
            "POST",
            "/api/v1/command?since=7",
            Some(&serde_json::json!({ "line": "list" })),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["method"], "POST");
        assert_eq!(v["path"], "/api/v1/command");
        assert_eq!(v["since"], "7");
        assert_eq!(v["auth"], "Bearer t0k");
        assert_eq!(v["body"], r#"{"line":"list"}"#);
    }

    #[test]
    #[ignore = "daily"]
    fn a_line_past_the_limit_is_a_400() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let _listener = serve(listener, |_| Response::text(200, "text/plain", "ok")).unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // A request line that never ends, sent at once so the refused reply
        // (and the close) can't reset the write side first.
        let mut flood = b"GET /".to_vec();
        flood.extend_from_slice(&[b'a'; 100_000]);
        let _ = stream.write_all(&flood);
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut text = String::new();
        let _ = stream.read_to_string(&mut text);
        assert!(text.starts_with("HTTP/1.1 400"), "{text}");
    }
}
