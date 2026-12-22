//! A blocking connection with vanilla's pipeline: optional AES/CFB8
//! encryption, VarInt21 framing and threshold compression on TCP. Memory pipes
//! use private u64-length framing without network compression or size limits. After login it
//! splits into a reader (for a receive thread) and a shareable writer, or
//! gives its stream up ([`Connection::detach`]) to be polled without blocking,
//! the halves then keeping only the framing, compression and encryption. It
//! runs over TCP, or over an in-memory pipe between two threads of one process
//! (vanilla's `LocalChannel`, which an integrated server's player uses).
use crate::{Error, Result, buf::Reader, crypto::Cfb8, frame};
use std::{
    io::{IoSlice, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

mod memory;
pub use memory::Pipe;

/// What a connection runs over.
enum Stream {
    Tcp(TcpStream),
    Memory(Pipe),
    /// Given up by [`Connection::detach`]: reads and writes fail.
    Detached,
}
fn detached() -> std::io::Error {
    std::io::ErrorKind::NotConnected.into()
}
impl Stream {
    fn try_clone(&self) -> std::io::Result<Self> {
        Ok(match self {
            Self::Tcp(s) => Self::Tcp(s.try_clone()?),
            Self::Memory(p) => Self::Memory(p.try_clone()),
            Self::Detached => Self::Detached,
        })
    }
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_read_timeout(timeout),
            Self::Memory(p) => {
                *p.timeout.lock().unwrap() = timeout;
                Ok(())
            }
            Self::Detached => Ok(()),
        }
    }
    fn read_timeout(&self) -> std::io::Result<Option<Duration>> {
        match self {
            Self::Tcp(s) => s.read_timeout(),
            Self::Memory(p) => Ok(*p.timeout.lock().unwrap()),
            Self::Detached => Ok(None),
        }
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_write_timeout(timeout),
            Self::Memory(_) | Self::Detached => Ok(()),
        }
    }
    fn write_timeout(&self) -> std::io::Result<Option<Duration>> {
        match self {
            Self::Tcp(s) => s.write_timeout(),
            Self::Memory(_) | Self::Detached => Ok(None),
        }
    }
    fn shutdown(&self) {
        match self {
            Self::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            Self::Memory(p) => p.shutdown(),
            Self::Detached => {}
        }
    }
}
impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(out),
            Self::Memory(p) => p.read(out),
            Self::Detached => Err(detached()),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(data),
            Self::Memory(p) => p.write(data),
            Self::Detached => Err(detached()),
        }
    }
    fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write_vectored(bufs),
            Self::Memory(p) => {
                let mut total = 0;
                for buf in bufs {
                    p.write_all(buf)?;
                    total += buf.len();
                }
                Ok(total)
            }
            Self::Detached => Err(detached()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            Self::Memory(p) => p.flush(),
            Self::Detached => Err(detached()),
        }
    }
}

/// A connection's stream, given up by [`Connection::detach`].
pub enum Socket {
    Tcp(TcpStream),
    Memory(Pipe),
}

/// Packets received/sent and bytes in/out, for the debug screen.
#[derive(Debug, Default)]
pub struct Counters {
    pub received: AtomicI64,
    pub sent: AtomicI64,
    pub bytes_in: AtomicI64,
    pub bytes_out: AtomicI64,
}

/// Above this capacity a drained reader gives its buffer back instead of retaining
/// the peak of the largest burst for the connection's life (the next fill resizes
/// from empty as usual).
const RELEASE_CAPACITY: usize = 1 << 20;

pub struct ConnReader {
    memory: bool,
    stream: Stream,
    /// Bytes read: `buffer[start..end]` are not consumed yet, and reads go
    /// straight into `buffer[end..]`.
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    inflater: frame::Inflater,
    decrypt: Option<Cfb8>,
    pub threshold: Option<usize>,
    pub counters: Arc<Counters>,
    /// Set for a server of an older release: what arrives is renumbered.
    adapter: Option<Arc<crate::adapter::Session>>,
    /// Set on a server for a client of an older release: what arrives is renumbered.
    older_client: Option<Arc<crate::adapter::ClientSession>>,
    /// The moment reads give up by, and the read timeout outside it ([`Self::set_deadline`]).
    deadline: Option<(Instant, Duration)>,
}
/// Closes a connection from another thread: a read or a write blocked on it fails.
pub struct Closer(Stream);
impl Closer {
    pub fn close(&self) {
        self.0.shutdown();
    }
}

/// What a server-side mod changes in one connection's outgoing play packets: a per-player view of the
/// level, a filter. It runs on the connection's network thread, as each packet is framed; the places a
/// packet names are in reach through [`crate::places::places_mut`].
pub trait ClientboundRewriter: Send + Sync {
    /// Whether this rewriter looks at play packets of type `id` at all: only those are decoded.
    fn wants(&self, id: i32) -> bool;
    /// Change `packet` in place; false drops it, so the client never hears of it.
    fn rewrite(&self, packet: &mut crate::packets::play::Clientbound) -> bool;
}

#[cfg(windows)]
struct WriteLimit {
    current: Box<dyn Fn() -> Duration + Send + Sync>,
    original: Option<Duration>,
    applied: Option<Duration>,
}

#[cfg(windows)]
impl WriteLimit {
    fn apply(&mut self, stream: &Stream) -> Result<()> {
        let left = (self.current)();
        if left.is_zero() {
            return Err(Error::timed_out());
        }
        let timeout = Some(self.original.map_or(left, |t| t.min(left)));
        if self.applied != timeout {
            stream.set_write_timeout(timeout)?;
            self.applied = timeout;
        }
        Ok(())
    }
}

pub struct ConnWriter {
    #[cfg(windows)]
    write_limit: Option<WriteLimit>,
    memory: bool,
    stream: Stream,
    encrypt: Option<Cfb8>,
    pub threshold: Option<usize>,
    counters: Arc<Counters>,
    /// Set for a server of an older release: what is sent is renumbered.
    adapter: Option<Arc<crate::adapter::Session>>,
    /// Set on a server for a client of an older release: what is sent is renumbered.
    older_client: Option<Arc<crate::adapter::ClientSession>>,
    /// Set on a server by a mod (`ClientboundRewriter`): what is sent is rewritten or dropped first.
    rewriter: Option<Arc<dyn ClientboundRewriter>>,
    /// The payload codecs the rewriter decodes custom payloads with (registered channels may
    /// exceed the discard cap an unregistered one has).
    rewriter_codecs: Option<Arc<crate::packets::custom_payload::PayloadCodecs>>,
}
/// `InetAddress.getByName` under Java's default `java.net.preferIPv6Addresses=false`: IPv4
/// addresses first, whatever order the system resolver gives (macOS lists IPv6 first). Vanilla
/// connects to that first address only; the rest stay here as fallbacks.
fn ipv4_first(mut addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    addrs.sort_by_key(SocketAddr::is_ipv6);
    addrs
}
/// RFC 8305's connection attempt delay: how long an address has alone before the next
/// one is tried beside it.
const ATTEMPT_DELAY: Duration = Duration::from_millis(250);
/// Both halves before the split.
pub struct Connection {
    pub reader: ConnReader,
    pub writer: ConnWriter,
}
/// A listener on every address of the machine, IPv6 and IPv4 at once, as Java's `ServerSocketChannel` bound
/// to no address listens (a vanilla server with `server-ip` empty): `[::]` with `IPV6_V6ONLY` off, so an IPv4
/// peer arrives as `::ffff:a.b.c.d`. `SO_REUSEADDR` as std's `TcpListener::bind` sets it on Unix, never on
/// Windows (where it would let another program take the port). Blocking, like std's.
pub fn bind_dual_stack(port: u16) -> std::io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    #[cfg(not(windows))]
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

fn configure_stream(stream: &TcpStream) -> Result<()> {
    stream.set_nodelay(true)?;
    let sock = socket2::SockRef::from(stream);
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(3));
    #[cfg(not(any(target_os = "windows", target_os = "openbsd")))]
    let keepalive = keepalive.with_retries(3);
    let _ = sock.set_tcp_keepalive(&keepalive);
    #[cfg(target_os = "linux")]
    {
        let _ = sock.set_quickack(true);
    }
    Ok(())
}

impl Connection {
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Self> {
        let addrs = crate::resolver::resolve_addresses(host, port)?;
        Self::connect_addresses(host, addrs, timeout)
    }
    /// Connect through Minecraft's SRV redirect. Status requests still use the
    /// original address in their handshake (`ServerStatusPinger.pingServer`).
    pub fn connect_server(host: &str, port: u16, timeout: Duration) -> Result<Self> {
        Self::connect_server_with_address(host, port, timeout).map(|(connection, _, _)| connection)
    }
    /// `ConnectScreen.startConnecting`: login handshakes use the resolved host
    /// and port, including an SRV redirect, rather than the status request's address.
    pub fn connect_server_with_address(
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<(Self, String, u16)> {
        let resolved = crate::resolver::resolve(host, port)?;
        let connection = Self::connect_addresses(host, resolved.addresses, timeout)?;
        Ok((connection, resolved.host, resolved.port))
    }
    /// Each address starts once the earlier ones fail or [`ATTEMPT_DELAY`] after the last
    /// start, alongside those still trying, and the first to connect wins: a dead address
    /// in a round-robin set costs 250 ms instead of the whole timeout.
    fn connect_addresses(host: &str, addrs: Vec<SocketAddr>, timeout: Duration) -> Result<Self> {
        Self::connect_addresses_with(host, addrs, timeout, |addr, timeout| {
            TcpStream::connect_timeout(&addr, timeout)
        })
    }
    fn connect_addresses_with<F>(
        host: &str,
        addrs: Vec<SocketAddr>,
        timeout: Duration,
        connect: F,
    ) -> Result<Self>
    where
        F: Fn(SocketAddr, Duration) -> std::io::Result<TcpStream> + Clone + Send + 'static,
    {
        let addrs = ipv4_first(addrs);
        let (send, recv) = std::sync::mpsc::channel();
        let mut errors: Vec<Option<std::io::Error>> = addrs.iter().map(|_| None).collect();
        let (mut started, mut pending) = (0, 0);
        loop {
            if let Some(&addr) = addrs.get(started) {
                let (send, index) = (send.clone(), started);
                let connect = connect.clone();
                let spawned = std::thread::Builder::new()
                    .name("horizon-connect".into())
                    .spawn(move || {
                        let _ = send.send((index, connect(addr, timeout)));
                    });
                match spawned {
                    Ok(_) => pending += 1,
                    Err(e) => errors[index] = Some(e),
                }
                started += 1;
            }
            if pending == 0 {
                if started < addrs.len() {
                    continue;
                }
                break;
            }
            let reply = if started < addrs.len() {
                match recv.recv_timeout(ATTEMPT_DELAY) {
                    Ok(reply) => reply,
                    Err(_) => continue,
                }
            } else {
                recv.recv().expect("a sender is held here")
            };
            pending -= 1;
            match reply {
                (_, Ok(stream)) => return Self::from_stream(stream),
                (index, Err(e)) => errors[index] = Some(e),
            }
        }
        // Report the first address's failure: it is the one vanilla tries, and the IPv6
        // fallbacks after it often fail only because the client has no IPv6 route.
        match errors.into_iter().flatten().next() {
            Some(e) => Err(Error::new(format!("Connection refused: {e}"))),
            None => Err(Error::unknown_host(host, None)),
        }
    }
    pub fn from_stream(stream: TcpStream) -> Result<Self> {
        configure_stream(&stream)?;
        Self::over(Stream::Tcp(stream))
    }
    /// A connection over one end of an in-memory [`Pipe`].
    pub fn local(pipe: Pipe) -> Self {
        Self::over(Stream::Memory(pipe)).expect("a pipe end clones")
    }
    fn over(stream: Stream) -> Result<Self> {
        let counters = Arc::new(Counters::default());
        let write = stream.try_clone()?;
        let memory = matches!(stream, Stream::Memory(_));
        Ok(Self {
            reader: ConnReader {
                memory,
                stream,
                buffer: Vec::new(),
                start: 0,
                end: 0,
                inflater: frame::Inflater::default(),
                decrypt: None,
                threshold: None,
                counters: counters.clone(),
                adapter: None,
                older_client: None,
                deadline: None,
            },
            writer: ConnWriter {
                #[cfg(windows)]
                write_limit: None,
                memory,
                stream: write,
                encrypt: None,
                threshold: None,
                counters,
                adapter: None,
                older_client: None,
                rewriter: None,
                rewriter_codecs: None,
            },
        })
    }
    /// Speak to a server of `version` from now on (before the handshake): packets are renumbered both
    /// ways (crate::adapter). The pinned version needs nothing.
    pub fn adapt(&mut self, version: crate::adapter::ServerVersion) {
        let session = (version != crate::adapter::ServerVersion::Current)
            .then(|| Arc::new(crate::adapter::Session::new(version)));
        self.reader.adapter = session.clone();
        self.writer.adapter = session;
    }
    /// Serve a client of `version` from now on (after its handshake): packets are renumbered both ways
    /// (crate::adapter::ClientSession). The pinned version needs nothing.
    pub fn serve_older(&mut self, version: crate::adapter::ServerVersion) {
        let session = (version != crate::adapter::ServerVersion::Current)
            .then(|| Arc::new(crate::adapter::ClientSession::new(version)));
        self.reader.older_client = session.clone();
        self.writer.older_client = session;
    }
    /// The older release this connection's client speaks to ([`Self::adapt`]), `None` for the pinned one.
    pub fn older_server(&self) -> Option<crate::adapter::ServerVersion> {
        self.reader.adapter.as_ref().map(|s| s.version)
    }
    /// The older release this connection's client is on ([`Self::serve_older`]), `None` for the pinned one.
    pub fn older_client(&self) -> Option<crate::adapter::ServerVersion> {
        self.reader.older_client.as_ref().map(|s| s.version)
    }
    /// `Connection.isMemoryConnection`: through a [`Pipe`] rather than a socket.
    pub fn is_memory(&self) -> bool {
        matches!(self.reader.stream, Stream::Memory(_))
    }
    /// ClientboundLoginCompressionPacket: negative thresholds disable compression.
    pub fn set_compression(&mut self, threshold: i32) {
        let t = usize::try_from(threshold).ok();
        self.reader.threshold = t;
        self.writer.threshold = t;
    }
    /// Connection.setupInboundCompression: what arrives is read with `threshold` (negative disables).
    pub fn set_compression_inbound(&mut self, threshold: i32) {
        self.reader.threshold = usize::try_from(threshold).ok();
    }
    /// Connection.setupOutboundCompression: what is sent is written with `threshold`.
    pub fn set_compression_outbound(&mut self, threshold: i32) {
        self.writer.threshold = usize::try_from(threshold).ok();
    }
    /// Connection.setEncryptionKey: both directions keyed with the shared secret.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.enable_encryption_keys((secret, secret), (secret, secret));
    }
    /// Connection.setInboundEncryptionKey: only what arrives is decrypted from now on.
    pub fn enable_inbound_encryption(&mut self, key: &[u8; 16], iv: &[u8; 16]) {
        let mut decrypt = Cfb8::new(key, iv);
        // Bytes already read past the last packet were sent encrypted.
        let r = &mut self.reader;
        decrypt.decrypt(&mut r.buffer[r.start..r.end]);
        self.reader.decrypt = Some(decrypt);
    }
    /// Connection.setOutboundEncryptionKey: only what is sent is encrypted from now on.
    pub fn enable_outbound_encryption(&mut self, key: &[u8; 16], iv: &[u8; 16]) {
        self.writer.encrypt = Some(Cfb8::new(key, iv));
    }
    /// Connection.setEncryptionKey with 26.4's per-direction keys and IVs: `inbound` decrypts what
    /// arrives, `outbound` encrypts what is sent, each as `(key, iv)`.
    pub fn enable_encryption_keys(
        &mut self,
        inbound: (&[u8; 16], &[u8; 16]),
        outbound: (&[u8; 16], &[u8; 16]),
    ) {
        let mut decrypt = Cfb8::new(inbound.0, inbound.1);
        // Bytes already read past the last packet were sent encrypted.
        let r = &mut self.reader;
        decrypt.decrypt(&mut r.buffer[r.start..r.end]);
        self.reader.decrypt = Some(decrypt);
        self.writer.encrypt = Some(Cfb8::new(outbound.0, outbound.1));
    }
    pub fn send(&mut self, body: &[u8]) -> Result<()> {
        self.writer.send(body)
    }
    pub fn recv(&mut self) -> Result<(i32, Vec<u8>)> {
        self.reader.recv()
    }
    pub fn split(self) -> (ConnReader, ConnWriter) {
        (self.reader, self.writer)
    }
    /// Take the stream out, to read and write it elsewhere (a poller's thread,
    /// without blocking): the halves keep the framing, compression and
    /// encryption, and bytes already read past the last packet. What arrives
    /// goes in through [`ConnReader::read_from`]; [`ConnWriter::frame_into`]
    /// makes what is to be sent. Their own reads and writes fail from now on.
    pub fn detach(mut self) -> (Socket, ConnReader, ConnWriter) {
        self.writer.stream = Stream::Detached;
        let socket = match std::mem::replace(&mut self.reader.stream, Stream::Detached) {
            Stream::Tcp(s) => Socket::Tcp(s),
            Stream::Memory(p) => Socket::Memory(p),
            Stream::Detached => unreachable!("a connection is detached once, by value"),
        };
        (socket, self.reader, self.writer)
    }
}

/// A packet read off a frame: (id, payload, the frame's contents when it was
/// compressed and they were asked for).
type Packet = (i32, Vec<u8>, Option<Vec<u8>>);

/// A packet with the frame it came in ([`ConnReader::recv_framed`]): a proxy
/// whose two sides use the same threshold can send `compressed` on as it is
/// ([`ConnWriter::send_contents`]) instead of compressing `payload` again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framed {
    pub id: i32,
    pub payload: Vec<u8>,
    /// The frame's contents as they arrived (the data length, then the zlib
    /// stream) when it was compressed, copied for the caller; None when it was
    /// not, or when a version adapter or an older client's renumbering changed
    /// the packet.
    pub compressed: Option<Vec<u8>>,
}
impl From<Packet> for Framed {
    fn from((id, payload, compressed): Packet) -> Self {
        Self {
            id,
            payload,
            compressed,
        }
    }
}

/// The next frame in a reader's buffer.
enum Next {
    Packet(Packet),
    /// A frame with no packet in it.
    Empty,
    /// No whole frame yet: the bytes it needs, once its length is known (0 before).
    Partial(usize),
}
impl ConnReader {
    fn header(&self) -> Result<Option<(usize, usize)>> {
        let bytes = &self.buffer[self.start..self.end];
        if !self.memory {
            return frame::header(bytes);
        }
        if bytes.len() < 8 {
            return Ok(None);
        }
        let len = usize::try_from(u64::from_le_bytes(bytes[..8].try_into().unwrap()))
            .ok()
            .filter(|len| len.checked_add(8).is_some())
            .ok_or_else(|| Error::new("memory frame length overflows address space"))?;
        Ok(Some((8, len)))
    }
    /// Read exactly `len` bytes as they are, with no framing.
    pub fn read_raw(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        self.stream.read_exact(&mut out)?;
        Ok(out)
    }
    /// Whether this reader uses the engine's in-memory transport.
    pub fn is_memory(&self) -> bool {
        self.memory
    }
    /// How this reader frames packets on the wire.
    pub fn framing(&self) -> Framing {
        if self.memory {
            Framing::Memory
        } else {
            Framing::Network(self.threshold)
        }
    }

    /// No bytes remain from a partial frame when the peer closes.
    pub fn at_frame_boundary(&self) -> bool {
        self.start == self.end
    }

    /// Block until a whole packet arrives: (id, payload).
    pub fn recv(&mut self) -> Result<(i32, Vec<u8>)> {
        self.recv_with(false).map(|(id, payload, _)| (id, payload))
    }
    /// [`Self::recv`], with the frame: read, inflated and checked as `recv`
    /// does, and counted the same.
    pub fn recv_framed(&mut self) -> Result<Framed> {
        self.recv_with(true).map(Framed::from)
    }
    /// [`Self::buffered`], with the frame.
    pub fn buffered_framed(&mut self) -> Result<Option<Framed>> {
        Ok(self.buffered_with(true)?.map(Framed::from))
    }
    /// [`Self::recv`], keeping a compressed frame's contents when `keep_frame`
    /// is set and no adapter renumbers what arrives.
    fn recv_with(&mut self, keep_frame: bool) -> Result<Packet> {
        if let Some((id, payload)) = self.adapter.as_ref().and_then(|a| a.next_incoming()) {
            return Ok((id, payload, None));
        }
        if let Some((id, payload)) = self
            .older_client
            .as_ref()
            .and_then(|c| c.next_serverbound())
        {
            return Ok((id, payload, None));
        }
        let keep_frame = keep_frame && self.adapter.is_none() && self.older_client.is_none();
        loop {
            match self.next(keep_frame)? {
                Next::Packet((id, payload, _)) if self.older_client.is_some() => {
                    let client = self.older_client.as_ref().expect("checked");
                    if let Some((id, payload)) = client.serverbound(id, payload)? {
                        return Ok((id, payload, None));
                    }
                }
                Next::Packet(packet) => match &self.adapter {
                    None => return Ok(packet),
                    Some(a) => {
                        if let Some((id, payload)) = a.clientbound(packet.0, packet.1)? {
                            return Ok((id, payload, None));
                        }
                        if let Some((id, payload)) = a.next_incoming() {
                            return Ok((id, payload, None));
                        }
                    }
                },
                Next::Empty => {}
                Next::Partial(wanted) => self.fill(wanted)?,
            }
        }
    }
    /// The next whole packet among the bytes already read, without reading
    /// more: for a detached reader, after [`Self::read_from`]. Only an older
    /// client's renumbering applies (a server's connection has no other).
    pub fn buffered(&mut self) -> Result<Option<(i32, Vec<u8>)>> {
        Ok(self
            .buffered_with(false)?
            .map(|(id, payload, _)| (id, payload)))
    }
    /// [`Self::buffered`], keeping a compressed frame's contents when
    /// `keep_frame` is set and no older client's renumbering applies.
    fn buffered_with(&mut self, keep_frame: bool) -> Result<Option<Packet>> {
        if let Some((id, payload)) = self
            .older_client
            .as_ref()
            .and_then(|c| c.next_serverbound())
        {
            return Ok(Some((id, payload, None)));
        }
        let keep_frame = keep_frame && self.older_client.is_none();
        loop {
            match self.next(keep_frame)? {
                Next::Packet((id, payload, _)) if self.older_client.is_some() => {
                    let client = self.older_client.as_ref().expect("checked");
                    if let Some((id, payload)) = client.serverbound(id, payload)? {
                        return Ok(Some((id, payload, None)));
                    }
                }
                Next::Packet(packet) => return Ok(Some(packet)),
                Next::Empty => {}
                Next::Partial(_) => return Ok(None),
            }
        }
    }
    /// Read once from `source` (a detached stream, without blocking) into the
    /// buffer: the bytes read, 0 at the end of the stream, or its error
    /// (`WouldBlock` when nothing waits).
    pub fn read_from(&mut self, source: &mut impl Read) -> std::io::Result<usize> {
        let wanted = match self.next_header() {
            Ok(Some((prefix, len))) => prefix + len,
            _ => 0,
        };
        self.fill_from(source, wanted)
    }
    /// The completed next frame header: (length-prefix bytes, payload bytes).
    fn next_header(&self) -> Result<Option<(usize, usize)>> {
        self.header()
    }
    /// Take the next frame off the buffer, if it is whole; with `keep_frame`, a
    /// compressed frame's contents come out with its packet.
    fn next(&mut self, keep_frame: bool) -> Result<Next> {
        // Read the VarInt21 length once; the same prefix is used to locate
        // the payload and to determine whether the full frame is available.
        let Some((prefix, len)) = self.next_header()? else {
            return Ok(Next::Partial(0));
        };
        let wanted = prefix + len;
        if self.end - self.start < wanted {
            return Ok(Next::Partial(wanted));
        }
        let frame = self.start + prefix..self.start + wanted;
        self.start = frame.end;
        let packet = self.packet(frame, keep_frame)?;
        if self.start == self.end && self.buffer.capacity() > RELEASE_CAPACITY {
            // Drained after a burst: give the peak-sized buffer back. The packet owns
            // its bytes, so nothing unconsumed is lost by resetting to empty.
            self.buffer.clear();
            self.buffer.shrink_to_fit();
            (self.start, self.end) = (0, 0);
        }
        Ok(match packet {
            Some(packet) => {
                self.counters.received.fetch_add(1, Ordering::Relaxed);
                Next::Packet(packet)
            }
            None => Next::Empty,
        })
    }
    /// The packet in `buffer[frame]`, or `None` for a frame with no packet in it:
    /// vanilla's PacketDecoder only decodes a packet from a readable buffer, so an
    /// empty compressed frame is skipped and the connection stays up. With
    /// `keep_frame`, a compressed frame's contents (the data length, then the
    /// zlib stream) come with the packet, copied.
    fn packet(
        &mut self,
        frame: std::ops::Range<usize>,
        keep_frame: bool,
    ) -> Result<Option<Packet>> {
        let frame = &self.buffer[frame];
        match if self.memory {
            frame::Body::Plain(0)
        } else {
            frame::body(frame, self.threshold, &mut self.inflater)?
        } {
            frame::Body::Plain(at) => {
                let body = &frame[at..];
                if body.is_empty() {
                    return Ok(None);
                }
                let mut r = Reader::new(body);
                let id = r.varint()?;
                Ok(Some((id, body[r.position()..].to_vec(), None)))
            }
            frame::Body::Inflated(mut body) => {
                let mut r = Reader::new(&body);
                let id = r.varint()?;
                let at = r.position();
                body.drain(..at);
                Ok(Some((id, body, keep_frame.then(|| frame.to_vec()))))
            }
        }
    }
    /// Read once from the stream into the buffer, with room for at least
    /// `frame` bytes of unconsumed data (a whole frame, once its length is known).
    fn fill(&mut self, frame: usize) -> Result<()> {
        if let Some((at, read)) = self.deadline {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::timed_out());
            }
            self.stream.set_read_timeout(Some(left.min(read)))?;
        }
        let mut stream = std::mem::replace(&mut self.stream, Stream::Detached);
        let read = self.fill_from(&mut stream, frame);
        self.stream = stream;
        match read {
            Ok(0) => Err(Error::end_of_stream()),
            Ok(_) => Ok(()),
            // A signal (a profiler attaching, SIGCHLD...) cut the read short
            // before any byte came: nothing is wrong with the connection, the
            // caller reads again.
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(()),
            // The read timeout passed: Windows reports TimedOut, Unix
            // WouldBlock.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                Err(Error::timed_out())
            }
            Err(e) => Err(e.into()),
        }
    }
    /// [`Self::fill`] from `source`: the bytes read, decrypted into the buffer.
    fn fill_from(&mut self, source: &mut impl Read, frame: usize) -> std::io::Result<usize> {
        const READ: usize = 1 << 16;
        if self.start == self.end {
            (self.start, self.end) = (0, 0);
        }
        let pending = self.end - self.start;
        let room = READ.max(frame.saturating_sub(pending));
        if self.buffer.len() - self.end < room {
            self.buffer.copy_within(self.start..self.end, 0);
            (self.start, self.end) = (0, pending);
            if self.buffer.len() < pending + room {
                self.buffer.resize(pending + room, 0);
            }
        }
        let n = source.read(&mut self.buffer[self.end..])?;
        self.counters
            .bytes_in
            .fetch_add(n as i64, Ordering::Relaxed);
        let data = &mut self.buffer[self.end..self.end + n];
        if let Some(c) = &mut self.decrypt {
            c.decrypt(data);
        }
        self.end += n;
        Ok(n)
    }
    /// A [`Closer`] for this connection.
    pub fn closer(&self) -> Result<Closer> {
        Ok(Closer(self.stream.try_clone()?))
    }
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<()> {
        Ok(self.stream.set_read_timeout(timeout)?)
    }
    pub fn read_timeout(&self) -> Result<Option<Duration>> {
        Ok(self.stream.read_timeout()?)
    }
    /// Reads give up at `deadline`, however slowly the bytes come: each read of the socket waits
    /// no longer than what is left of it (nor than `read`, the timeout outside it), and one that
    /// would start after it fails as a read timeout. A plain read timeout restarts with every
    /// byte, so a frame sent a byte at a time could keep a read going for good. None ends the
    /// deadline and puts `read` back.
    pub fn set_deadline(&mut self, deadline: Option<Instant>, read: Duration) -> Result<()> {
        self.deadline = deadline.map(|at| (at, read));
        if deadline.is_none() {
            self.stream.set_read_timeout(Some(read))?;
        }
        Ok(())
    }
}
/// Immutable post-login packet framing for a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// Private local transport, without network packet limits.
    Memory,
    /// TCP framing, optionally with threshold compression.
    Network(Option<usize>),
}
impl Framing {
    /// Prepare contents without an outer length prefix.
    pub fn contents(self, body: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::Memory => Ok(body.to_vec()),
            Self::Network(t) => frame::contents(body, t),
        }
    }
    /// Prepare contents, clearing and reusing `out`.
    pub fn contents_into(self, body: &[u8], out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Memory => {
                out.clear();
                out.extend_from_slice(body);
                Ok(())
            }
            Self::Network(t) => frame::contents_into(body, t, out),
        }
    }
    /// Prepare contents, retaining ownership when no compression is needed.
    pub fn contents_owned(self, body: Vec<u8>) -> Result<Vec<u8>> {
        match self {
            Self::Memory => Ok(body),
            Self::Network(t) => frame::contents_owned(body, t),
        }
    }
}
impl ConnWriter {
    /// An offline wire fixture must never process encrypted frames.
    pub fn encrypted(&self) -> bool {
        self.encrypt.is_some()
    }

    /// Remove this exact writer, leaving an explicitly disconnected placeholder.
    pub fn take(&mut self) -> Self {
        let placeholder = Self {
            #[cfg(windows)]
            write_limit: None,
            memory: self.memory,
            stream: Stream::Detached,
            encrypt: None,
            threshold: None,
            counters: self.counters.clone(),
            adapter: None,
            older_client: None,
            rewriter: None,
            rewriter_codecs: None,
        };
        std::mem::replace(self, placeholder)
    }

    /// An independent shutdown handle for this writer.
    pub fn closer(&self) -> Result<Closer> {
        Ok(Closer(self.stream.try_clone()?))
    }
    /// Encode frame contents for this transport. Memory packets bypass network
    /// compression and its size limits; use this before `frame_into` when detached.
    pub fn contents(&self, body: &[u8]) -> Result<Vec<u8>> {
        self.framing().contents(body)
    }
    /// Capture the connection's immutable framing mode after login.
    pub fn framing(&self) -> Framing {
        if self.memory {
            Framing::Memory
        } else {
            Framing::Network(self.threshold)
        }
    }

    /// The server release selected for this connection (local play uses the pinned release).
    pub fn server_version(&self) -> crate::adapter::ServerVersion {
        self.adapter
            .as_ref()
            .map_or(crate::adapter::ServerVersion::Current, |a| a.version)
    }

    /// The old ServerData flag, once it arrived on a pre-component connection.
    pub fn legacy_secure_chat_enforcement(&self) -> Option<bool> {
        self.adapter
            .as_ref()
            .and_then(|a| a.legacy_secure_chat_enforcement())
    }

    /// The hashed biome seed an older server sent last ([`crate::adapter::Session::biome_seed`]), live
    /// after the writer moved to another thread; `None` for the pinned release, whose chunks carry their
    /// biomes zoomed.
    pub fn biome_seed_observer(&self) -> impl Fn() -> Option<i64> + Send + Sync + 'static {
        let adapter = self.adapter.clone();
        move || adapter.as_ref().map(|a| a.biome_seed())
    }

    /// Observe live secure-chat metadata after moving the writer to another thread.
    pub fn legacy_secure_chat_observer(&self) -> impl Fn() -> Option<bool> + Send + Sync + 'static {
        let adapter = self.adapter.clone();
        move || {
            adapter
                .as_ref()
                .and_then(|a| a.legacy_secure_chat_enforcement())
        }
    }

    /// Write bytes as they are, with no framing: the legacy server list ping
    /// (`LegacyServerPinger`) is not a framed protocol.
    pub fn write_raw(&mut self, data: &[u8]) -> Result<()> {
        self.stream.write_all(data)?;
        self.stream.flush()?;
        Ok(())
    }
    /// Whether this connection serves a client of an older release ([`Connection::serve_older`]): only
    /// then does a body become other bodies, so the rest can frame the borrowed body as it is.
    pub fn serves_older_client(&self) -> bool {
        self.older_client.is_some()
    }
    /// The packet bodies this connection's client takes for one body, in order: renumbered for a client of an
    /// older release ([`Connection::serve_older`]), none when it has no such packet, and what the packet brought
    /// with it (a boat's wood, an experience orb's value) after it; the body itself otherwise.
    pub fn for_client<'a>(&self, body: &'a [u8]) -> Result<Vec<std::borrow::Cow<'a, [u8]>>> {
        let Some(body) = self.rewritten(body)? else {
            return Ok(Vec::new());
        };
        match &self.older_client {
            None => Ok(vec![body]),
            Some(client) => Ok(client
                .clientbound_all(&body)?
                .into_iter()
                .map(std::borrow::Cow::Owned)
                .collect()),
        }
    }
    /// The older release this connection's client is on ([`Connection::serve_older`]), `None` for the pinned one.
    pub fn older_client(&self) -> Option<crate::adapter::ServerVersion> {
        self.older_client.as_ref().map(|s| s.version)
    }
    /// The client is of this release and no mod rewrites what it is sent: its bodies go out as they are
    /// ([`Self::for_client`]).
    pub fn for_client_is_plain(&self) -> bool {
        self.older_client.is_none() && self.rewriter.is_none()
    }
    /// Rewrite what this connection sends with `rewriter` from now on (a server's play connection),
    /// decoding custom payloads with `codecs`, the connection's registered channels.
    pub fn set_rewriter(
        &mut self,
        rewriter: Arc<dyn ClientboundRewriter>,
        codecs: Option<Arc<crate::packets::custom_payload::PayloadCodecs>>,
    ) {
        self.rewriter = Some(rewriter);
        self.rewriter_codecs = codecs;
    }
    /// Prepared `contents` (a body already through [`Self::contents`], as a published payload is) as
    /// the rewriter leaves it, in order: the same bytes when there is none or it doesn't want the
    /// packet, nothing when it drops it, and otherwise the contents of the bodies this connection's
    /// client takes for the rewritten packet, as [`Self::for_client`] adapts them (none when an
    /// older client has no such packet).
    pub fn rewritten_contents<'a>(
        &self,
        contents: &'a [u8],
    ) -> Result<Vec<std::borrow::Cow<'a, [u8]>>> {
        if self.rewriter.is_none() {
            return Ok(vec![std::borrow::Cow::Borrowed(contents)]);
        }
        let threshold = if self.memory { None } else { self.threshold };
        let body = crate::frame::body(contents, threshold, &mut crate::frame::Inflater::default())?;
        let body = match &body {
            crate::frame::Body::Plain(start) => &contents[*start..],
            crate::frame::Body::Inflated(body) => &body[..],
        };
        // A published body is already in an older client's numbering
        // (`PlayerSender::body_for_client`): the rewriter reads it under this release's id, and what
        // it makes goes back down. Published bodies are plugin messages, whose layout every release
        // shares; only the id differs.
        let pinned;
        let body = match &self.older_client {
            None => body,
            Some(client) => {
                let mut r = crate::buf::Reader::new(body);
                let id = r.varint()?;
                let Some(up) = client.version.clientbound_id(crate::State::Play, id) else {
                    return Ok(vec![std::borrow::Cow::Borrowed(contents)]);
                };
                let mut out = Vec::with_capacity(body.len() + 1);
                crate::buf::write_varint(&mut out, up);
                out.extend_from_slice(&body[body.len() - r.remaining()..]);
                pinned = out;
                &pinned[..]
            }
        };
        Ok(match self.rewritten(body)? {
            None => Vec::new(),
            Some(std::borrow::Cow::Borrowed(_)) => vec![std::borrow::Cow::Borrowed(contents)],
            // A rewriter may make another packet than the payload it read, whose layout differs
            // by release: an older client's bodies are adapted as `for_client` adapts them.
            Some(std::borrow::Cow::Owned(packet)) => {
                let bodies = match &self.older_client {
                    None => vec![packet],
                    Some(client) => client.clientbound_all(&packet)?,
                };
                bodies
                    .iter()
                    .map(|body| Ok(std::borrow::Cow::Owned(self.contents(body)?)))
                    .collect::<Result<_>>()?
            }
        })
    }
    /// `body` as the rewriter leaves it: itself when there is none or it doesn't want the packet, `None`
    /// when it drops it.
    fn rewritten<'a>(&self, body: &'a [u8]) -> Result<Option<std::borrow::Cow<'a, [u8]>>> {
        let Some(rewriter) = &self.rewriter else {
            return Ok(Some(std::borrow::Cow::Borrowed(body)));
        };
        let mut reader = crate::buf::Reader::new(body);
        let id = reader.varint()?;
        if !rewriter.wants(id) {
            return Ok(Some(std::borrow::Cow::Borrowed(body)));
        }
        let payload = &body[body.len() - reader.remaining()..];
        let mut packet = match &self.rewriter_codecs {
            Some(codecs) => {
                crate::packets::play::Clientbound::decode_with_payload_codecs(id, payload, codecs)?
            }
            None => crate::packets::play::Clientbound::decode(id, payload)?,
        };
        if !rewriter.rewrite(&mut packet) {
            return Ok(None);
        }
        // What the rewriter made is checked as anything sent is.
        let encoded = match &self.rewriter_codecs {
            Some(codecs) => packet.try_encode_with_payload_codecs(codecs)?,
            None => packet.try_encode()?,
        };
        Ok(Some(std::borrow::Cow::Owned(encoded)))
    }
    /// Send one packet body (VarInt id + payload).
    pub fn send(&mut self, body: &[u8]) -> Result<()> {
        if !self.for_client_is_plain() {
            for body in self.for_client(body)? {
                self.send_contents(&self.contents(&body)?)?;
            }
            return Ok(());
        }
        if let Some(a) = self.adapter.clone() {
            if let Some(body) = a.serverbound(body)? {
                self.send_contents(&self.contents(&body)?)?;
            }
            for body in a.take_outgoing() {
                self.send_contents(&self.contents(&body)?)?;
            }
            return Ok(());
        }
        self.send_contents(&self.contents(body)?)
    }
    /// Send a batch of packet bodies (optionally reusing already-compressed frame contents when
    /// the framing matches) in a single coalesced write to the underlying stream.
    pub fn send_batch_framed(
        &mut self,
        items: &[(&[u8], Option<&[u8]>)],
        scratch: &mut Vec<u8>,
    ) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        if items.len() == 1 && items[0].1.is_none() {
            return self.send(items[0].0);
        }
        scratch.clear();
        // Kept frames are only good for a body that goes out unchanged.
        let plain = self.for_client_is_plain() && self.adapter.is_none();
        let mut contents = Vec::new();
        for &(body, kept_frame) in items {
            match kept_frame {
                Some(frame) if plain => self.frame_into(frame, scratch),
                _ => self.frame_body_into(body, &mut contents, scratch)?,
            }
        }
        if !scratch.is_empty() {
            self.write_framed(scratch)?;
        }
        Ok(())
    }
    /// Frame one packet body (VarInt id + payload) into `out` without writing it yet,
    /// mirroring [`Self::send`] for batched writers.
    pub fn frame_body_into(
        &mut self,
        body: &[u8],
        scratch: &mut Vec<u8>,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        if !self.for_client_is_plain() {
            for body in self.for_client(body)? {
                self.framing().contents_into(&body, scratch)?;
                self.frame_into(scratch, out);
            }
            return Ok(());
        }
        if let Some(a) = self.adapter.clone() {
            if let Some(body) = a.serverbound(body)? {
                self.framing().contents_into(&body, scratch)?;
                self.frame_into(scratch, out);
            }
            for body in a.take_outgoing() {
                self.framing().contents_into(&body, scratch)?;
                self.frame_into(scratch, out);
            }
            return Ok(());
        }
        self.framing().contents_into(body, scratch)?;
        self.frame_into(scratch, out);
        Ok(())
    }
    /// Write bytes already framed by [`Self::frame_into`] or [`Self::frame_body_into`].
    pub fn write_framed(&mut self, framed: &[u8]) -> Result<()> {
        #[cfg(windows)]
        if self.write_limit.is_some() {
            return self.write_frame(&mut [IoSlice::new(framed)]);
        }
        self.stream.write_all(framed)?;
        Ok(())
    }
    /// Send a frame whose contents [`Self::contents`] made for this transport.
    pub fn send_contents(&mut self, contents: &[u8]) -> Result<()> {
        if self.encrypt.is_none() {
            // No cipher needs the contiguous frame: the length header (on the
            // stack) and the contents go out in one vectored write, with no
            // per-packet allocation or copy of the contents.
            let mut head = [0u8; 8];
            let head_len = if self.memory {
                head.copy_from_slice(&(contents.len() as u64).to_le_bytes());
                8
            } else {
                let mut v = contents.len() as u32;
                let mut n = 0;
                loop {
                    if v & !0x7F == 0 {
                        head[n] = v as u8;
                        n += 1;
                        break;
                    }
                    head[n] = (v as u8 & 0x7F) | 0x80;
                    v >>= 7;
                    n += 1;
                }
                n
            };
            self.count_frames(1, (head_len + contents.len()) as i64);
            return self
                .write_frame(&mut [IoSlice::new(&head[..head_len]), IoSlice::new(contents)]);
        }
        let mut framed = Vec::with_capacity(contents.len() + 3);
        self.frame_into(contents, &mut framed);
        #[cfg(windows)]
        if self.write_limit.is_some() {
            return self.write_frame(&mut [IoSlice::new(&framed)]);
        }
        self.stream.write_all(&framed)?;
        Ok(())
    }

    fn write_frame(&mut self, mut bufs: &mut [IoSlice<'_>]) -> Result<()> {
        while !bufs.is_empty() {
            #[cfg(windows)]
            if let Some(limit) = &mut self.write_limit {
                limit.apply(&self.stream)?;
            }
            match self.stream.write_vectored(bufs) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "failed to write whole frame",
                    )
                    .into());
                }
                Ok(n) => IoSlice::advance_slices(&mut bufs, n),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    // A Winsock send timeout leaves the stream indeterminate. A
                    // keep-alive writer may be the only one to see this error.
                    #[cfg(windows)]
                    if self.write_limit.is_some() && e.kind() == std::io::ErrorKind::TimedOut {
                        self.shutdown();
                    }
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    /// Winsock shutdown need not wake a pending send. Bound each blocking frame
    /// write, including retries, without extending the ordinary socket timeout.
    /// The limit travels with the writer when it is handed to a queue.
    #[cfg(windows)]
    pub fn limit_writes(
        &mut self,
        current: impl Fn() -> Duration + Send + Sync + 'static,
    ) -> Result<()> {
        self.clear_write_limit()?;
        let original = self.write_timeout()?;
        self.write_limit = Some(WriteLimit {
            current: Box::new(current),
            original,
            applied: original,
        });
        Ok(())
    }

    /// Put back the timeout that was in force before [`Self::limit_writes`].
    #[cfg(windows)]
    pub fn clear_write_limit(&mut self) -> Result<()> {
        if let Some(old) = self.write_limit.take()
            && old.original != old.applied
        {
            self.stream.set_write_timeout(old.original)?;
        }
        Ok(())
    }

    /// [`Self::frame_into`] of what `frame::contents` makes of a body shorter than the
    /// compression threshold (a zero for the uncompressed size, then the body), written at
    /// once: no vector of its own, one copy of the body instead of two. The caller checked
    /// the threshold (`Framing::Network(Some(t))`, `body.len() < t`) and that the body is shorter
    /// than `frame::MAX_FRAME`, which `contents` refuses.
    pub fn frame_small_into(&mut self, body: &[u8], out: &mut Vec<u8>) {
        let written = self.frame_small_uncounted(body, out);
        self.count_frames(1, written);
    }
    /// [`Self::frame_small_into`] without the counters (two atomic adds for each packet): the
    /// caller adds up what it framed and gives it to [`Self::count_frames`] once.
    pub fn frame_small_uncounted(&mut self, body: &[u8], out: &mut Vec<u8>) -> i64 {
        let at = out.len();
        debug_assert!(
            !self.memory
                && self.threshold.is_some_and(|t| body.len() < t)
                && body.len() < crate::frame::MAX_FRAME
        );
        // The frame's length (the uncompressed-size zero and the body), a VarInt, and the
        // zero: written from the stack, with one check of the buffer's room.
        let (mut head, mut n, mut v) = ([0u8; 6], 0, body.len() as u32 + 1);
        while v > 0x7F {
            head[n] = (v as u8 & 0x7F) | 0x80;
            v >>= 7;
            n += 1;
        }
        head[n] = v as u8;
        n += 2;
        out.reserve(n + body.len());
        out.extend_from_slice(&head[..n]);
        out.extend_from_slice(body);
        if let Some(c) = &mut self.encrypt {
            c.encrypt(&mut out[at..]);
        }
        (out.len() - at) as i64
    }
    /// What `frames` frames of `bytes` bytes add to the connection's counters.
    pub fn count_frames(&self, frames: i64, bytes: i64) {
        if frames != 0 {
            self.counters.sent.fetch_add(frames as _, Ordering::Relaxed);
            self.counters.bytes_out.fetch_add(bytes, Ordering::Relaxed);
        }
    }
    /// The bytes [`Self::send_contents`] writes, appended to `out` instead: a
    /// detached writer's, written later, in the order framed (the cipher
    /// runs on).
    pub fn frame_into(&mut self, contents: &[u8], out: &mut Vec<u8>) {
        let at = out.len();
        if self.memory {
            out.extend_from_slice(&(contents.len() as u64).to_le_bytes());
        } else {
            crate::buf::write_varint(out, contents.len() as i32);
        }
        out.extend_from_slice(contents);
        if let Some(c) = &mut self.encrypt {
            c.encrypt(&mut out[at..]);
        }
        self.counters.sent.fetch_add(1, Ordering::Relaxed);
        self.counters
            .bytes_out
            .fetch_add((out.len() - at) as i64, Ordering::Relaxed);
    }
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<()> {
        Ok(self.stream.set_write_timeout(timeout)?)
    }
    pub fn write_timeout(&self) -> Result<Option<Duration>> {
        Ok(self.stream.write_timeout()?)
    }
    pub fn shutdown(&self) {
        self.stream.shutdown();
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    /// A frame that comes a byte at a time never completes past the reader's deadline: each byte
    /// would restart a plain read timeout, the deadline doesn't move.
    #[test]
    fn a_frame_trickled_a_byte_at_a_time_ends_at_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let sender = std::thread::spawn(move || {
            let mut client = TcpStream::connect(address).unwrap();
            // A frame of 200 bytes announced, its body sent a byte every 20 ms.
            let _ = client.write_all(&[200, 1]);
            for _ in 0..400 {
                if client.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut connection = Connection::from_stream(stream).unwrap();
        let read = Duration::from_secs(30);
        let start = Instant::now();
        connection
            .reader
            .set_deadline(Some(start + Duration::from_millis(300)), read)
            .unwrap();
        let err = connection
            .reader
            .recv()
            .expect_err("no frame within the deadline");
        assert_eq!(err.to_string(), Error::timed_out().to_string());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        connection.reader.set_deadline(None, read).unwrap();
        drop(connection);
        sender.join().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Mutex;

    #[test]
    fn ipv4_first_keeps_each_familys_order() {
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        let resolved = vec![
            a("[2001:db8::1]:25565"),
            a("192.0.2.1:25565"),
            a("[2001:db8::2]:25565"),
            a("10.0.0.1:25565"),
        ];
        assert_eq!(
            ipv4_first(resolved),
            [
                a("192.0.2.1:25565"),
                a("10.0.0.1:25565"),
                a("[2001:db8::1]:25565"),
                a("[2001:db8::2]:25565"),
            ]
        );
    }

    /// Moves every place a block update or a chunk forget names one chunk along X, and drops sounds.
    struct EastAndQuiet;
    impl ClientboundRewriter for EastAndQuiet {
        fn wants(&self, id: i32) -> bool {
            use crate::ids::play::clientbound::*;
            [BLOCK_UPDATE, FORGET_LEVEL_CHUNK, SOUND].contains(&id)
        }
        fn rewrite(&self, packet: &mut crate::packets::play::Clientbound) -> bool {
            if matches!(packet, crate::packets::play::Clientbound::Sound(_)) {
                return false;
            }
            crate::places::places_mut(packet, |place| match place {
                crate::places::Place::Block(p) => p[0] += 16,
                crate::places::Place::Chunk { x, .. } => *x += 1,
                _ => {}
            });
            true
        }
    }

    /// A registered channel's payload past the discard cap of an unregistered one (1 MiB) reaches
    /// the rewriter on the prepared path: it is decoded with the connection's codecs.
    #[test]
    fn a_rewriter_reads_a_large_registered_payload() {
        use crate::packets::custom_payload::{
            CustomPayload, PayloadCodecs, PayloadFlow, PayloadProtocol,
        };
        use crate::packets::play::Clientbound;
        struct Mark;
        impl ClientboundRewriter for Mark {
            fn wants(&self, id: i32) -> bool {
                id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
            }
            fn rewrite(&self, packet: &mut Clientbound) -> bool {
                if let Clientbound::CustomPayload(p) = packet {
                    p.data.push(7);
                }
                true
            }
        }
        let codecs = Arc::new(PayloadCodecs::from_channels([(
            "test:big".into(),
            PayloadProtocol::Play,
            PayloadFlow::ToClient,
        )]));
        let size = crate::packets::custom_payload::CLIENTBOUND_LIMIT + 1;
        let body = Clientbound::CustomPayload(CustomPayload {
            channel: "test:big".into(),
            data: vec![1; size],
        })
        .try_encode_with_payload_codecs(&codecs)
        .unwrap();
        let mut w = writer(false);
        let prepared = w.contents(&body).unwrap();
        // Without the codecs the payload is refused as an unregistered one would be.
        w.set_rewriter(Arc::new(Mark), None);
        assert!(w.rewritten_contents(&prepared).is_err());
        w.set_rewriter(Arc::new(Mark), Some(codecs.clone()));
        let out = w.rewritten_contents(&prepared).unwrap().remove(0);
        let body = match crate::frame::body(
            &out,
            if w.memory { None } else { w.threshold },
            &mut crate::frame::Inflater::default(),
        )
        .unwrap()
        {
            crate::frame::Body::Plain(start) => out[start..].to_vec(),
            crate::frame::Body::Inflated(body) => body,
        };
        let mut r = crate::buf::Reader::new(&body);
        let id = r.varint().unwrap();
        let packet = Clientbound::decode_with_payload_codecs(
            id,
            &body[body.len() - r.remaining()..],
            &codecs,
        )
        .unwrap();
        assert!(matches!(packet, Clientbound::CustomPayload(p) if p.data.len() == size + 1));
    }

    /// A published body for an older client is in that client's numbering: the rewriter reads it
    /// under this release's id and what it makes goes back down. 1.21.5 numbers custom_payload
    /// 26, one up from pinned 26.4's 25 (1.21.4's 25 is the pinned one now).
    #[test]
    fn a_rewriter_reads_an_older_clients_published_payload() {
        use crate::packets::custom_payload::CustomPayload;
        use crate::packets::play::Clientbound;
        struct Mark;
        impl ClientboundRewriter for Mark {
            fn wants(&self, id: i32) -> bool {
                id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
            }
            fn rewrite(&self, packet: &mut Clientbound) -> bool {
                if let Clientbound::CustomPayload(p) = packet {
                    p.data.push(7);
                }
                true
            }
        }
        let version = crate::adapter::ServerVersion::V1_21_5;
        let body = Clientbound::CustomPayload(CustomPayload {
            channel: "test:small".into(),
            data: vec![1, 2],
        })
        .encode();
        let down = version
            .clientbound_body_down(crate::State::Play, body)
            .unwrap();
        let older_id = crate::buf::Reader::new(&down).varint().unwrap();
        assert_ne!(older_id, crate::ids::play::clientbound::CUSTOM_PAYLOAD);
        let mut w = writer(false);
        w.older_client = Some(Arc::new(crate::adapter::ClientSession::in_play(version)));
        w.set_rewriter(Arc::new(Mark), None);
        let prepared = w.contents(&down).unwrap();
        let out = w.rewritten_contents(&prepared).unwrap().remove(0);
        let threshold = if w.memory { None } else { w.threshold };
        let body = match crate::frame::body(&out, threshold, &mut crate::frame::Inflater::default())
            .unwrap()
        {
            crate::frame::Body::Plain(start) => out[start..].to_vec(),
            crate::frame::Body::Inflated(body) => body,
        };
        let mut r = crate::buf::Reader::new(&body);
        assert_eq!(r.varint().unwrap(), older_id);
        let packet = Clientbound::decode(
            crate::ids::play::clientbound::CUSTOM_PAYLOAD,
            &body[body.len() - r.remaining()..],
        )
        .unwrap();
        assert!(matches!(packet, Clientbound::CustomPayload(p) if p.data == [1, 2, 7]));
    }

    /// A rewriter that turns an older client's published payload into another packet, whose
    /// layout differs by release (an entity's velocity): the prepared route adapts it to the
    /// client's release as `for_client` does, not only its id.
    #[test]
    fn a_rewritten_payload_becomes_the_older_clients_own_packet() {
        use crate::packets::custom_payload::CustomPayload;
        use crate::packets::play::{AddEntity, Clientbound};
        fn spawn() -> Clientbound {
            Clientbound::AddEntity(AddEntity {
                id: 5,
                uuid: 9,
                // Pinned 100 has no 1.21.4 counterpart (the spawn would be dropped); 1 maps to 1.
                kind: 1,
                position: [1.5, 64.0, -3.25],
                velocity: [0.25, 0.5, -0.125],
                pitch: 0,
                yaw: 64,
                head_yaw: 64,
                data: 0,
            })
        }
        struct Spawn;
        impl ClientboundRewriter for Spawn {
            fn wants(&self, id: i32) -> bool {
                id == crate::ids::play::clientbound::CUSTOM_PAYLOAD
            }
            fn rewrite(&self, packet: &mut Clientbound) -> bool {
                *packet = spawn();
                true
            }
        }
        let version = crate::adapter::ServerVersion::V1_21_4;
        let session = Arc::new(crate::adapter::ClientSession::in_play(version));
        let payload = Clientbound::CustomPayload(CustomPayload {
            channel: "test:small".into(),
            data: vec![1, 2],
        })
        .encode();
        let down = version
            .clientbound_body_down(crate::State::Play, payload)
            .unwrap();
        let mut w = writer(false);
        w.older_client = Some(session.clone());
        w.set_rewriter(Arc::new(Spawn), None);
        let prepared = w.contents(&down).unwrap();
        let out = w.rewritten_contents(&prepared).unwrap();
        let expected: Vec<_> = session
            .clientbound_all(&spawn().encode())
            .unwrap()
            .iter()
            .map(|body| w.contents(body).unwrap())
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(out.iter().map(|c| c.to_vec()).collect::<Vec<_>>(), expected);
        // Not just the id renumbered: the older layout differs from this release's.
        let renumbered = version
            .clientbound_body_down(crate::State::Play, spawn().encode())
            .unwrap();
        assert_ne!(expected[0], w.contents(&renumbered).unwrap());
    }

    /// Prepared contents, compressed or not, go through the rewriter as a body does: rewritten,
    /// dropped, or the same bytes when it doesn't want them.
    #[test]
    fn a_rewriter_sees_prepared_contents_too() {
        use crate::packets::play::{BlockUpdate, Clientbound, SetChunkCacheCenter, Sound};
        let mut w = writer(false);
        let center = w
            .contents(
                &Clientbound::SetChunkCacheCenter(SetChunkCacheCenter { x: 2, z: 3 }).encode(),
            )
            .unwrap();
        assert!(matches!(
            w.rewritten_contents(&center).unwrap()[..],
            [std::borrow::Cow::Borrowed(_)]
        ));
        w.set_rewriter(Arc::new(EastAndQuiet), None);
        assert!(
            matches!(&w.rewritten_contents(&center).unwrap()[..], [std::borrow::Cow::Borrowed(b)] if *b == &center[..])
        );
        let block = Clientbound::BlockUpdate(BlockUpdate {
            pos: [6, 64, 2],
            state: 1,
        })
        .encode();
        let moved = Clientbound::BlockUpdate(BlockUpdate {
            pos: [22, 64, 2],
            state: 1,
        })
        .encode();
        let prepared = w.contents(&block).unwrap();
        let out = w.rewritten_contents(&prepared).unwrap().remove(0);
        assert_eq!(&out[..], &w.contents(&moved).unwrap()[..]);
        // Over the threshold the contents are compressed: still read and rewritten.
        w.threshold = Some(1);
        let prepared = w.contents(&block).unwrap();
        let out = w.rewritten_contents(&prepared).unwrap().remove(0);
        assert_eq!(&out[..], &w.contents(&moved).unwrap()[..]);
        let sound = Clientbound::Sound(Sound {
            sound: (1, None),
            source: 0,
            x: 0,
            y: 0,
            z: 0,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
        })
        .encode();
        assert!(
            w.rewritten_contents(&w.contents(&sound).unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_rewriter_changes_or_drops_what_it_wants_and_leaves_the_rest() {
        use crate::packets::play::{BlockUpdate, Clientbound, SetChunkCacheCenter, Sound};
        let mut w = writer(false);
        let center = Clientbound::SetChunkCacheCenter(SetChunkCacheCenter { x: 2, z: 3 }).encode();
        assert!(w.for_client_is_plain());
        w.set_rewriter(Arc::new(EastAndQuiet), None);
        assert!(!w.for_client_is_plain());
        let block = Clientbound::BlockUpdate(BlockUpdate {
            pos: [6, 64, 2],
            state: 1,
        })
        .encode();
        let out = w.for_client(&block).unwrap();
        let mut r = crate::buf::Reader::new(&out[0]);
        let id = r.varint().unwrap();
        let moved = Clientbound::decode(id, &out[0][out[0].len() - r.remaining()..]).unwrap();
        assert!(matches!(moved, Clientbound::BlockUpdate(b) if b.pos == [22, 64, 2]));
        // Not wanted: the same bytes, not decoded again.
        let out = w.for_client(&center).unwrap();
        assert!(matches!(&out[..], [std::borrow::Cow::Borrowed(b)] if *b == &center[..]));
        let sound = Clientbound::Sound(Sound {
            sound: (1, None),
            source: 0,
            x: 0,
            y: 0,
            z: 0,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
        })
        .encode();
        assert!(w.for_client(&sound).unwrap().is_empty());
    }

    fn writer(encrypted: bool) -> ConnWriter {
        ConnWriter {
            memory: false,
            #[cfg(windows)]
            write_limit: None,
            stream: Stream::Detached,
            encrypt: encrypted.then(|| Cfb8::new(&[7; 16], &[9; 16])),
            threshold: Some(256),
            counters: Arc::default(),
            adapter: None,
            older_client: None,
            rewriter: None,
            rewriter_codecs: None,
        }
    }

    /// A body under the compression threshold framed in place is the frame the general path
    /// makes of it (`contents`, then `frame_into`), byte for byte, encrypted or not, with the
    /// counters of the same frames, across the lengths where the VarInt grows a byte.
    #[test]
    fn a_small_body_framed_in_place_is_its_general_frame() {
        for encrypted in [false, true] {
            let (mut general, mut small) = (writer(encrypted), writer(encrypted));
            let (mut want, mut got) = (Vec::new(), Vec::new());
            for len in [0, 1, 5, 62, 63, 64, 126, 127, 128, 200, 254, 255] {
                let body: Vec<u8> = (0..len).map(|i| (i * 7 + len) as u8).collect();
                let contents = general.contents(&body).unwrap();
                general.frame_into(&contents, &mut want);
                small.frame_small_into(&body, &mut got);
                assert_eq!(got, want, "length {len}, encrypted {encrypted}");
            }
            let counted = |w: &ConnWriter| {
                (
                    w.counters.sent.load(Ordering::Relaxed),
                    w.counters.bytes_out.load(Ordering::Relaxed),
                )
            };
            assert_eq!(counted(&small), counted(&general));
            // A run framed with its counters given once adds up to the same.
            let mut tallied = writer(encrypted);
            let (mut bytes, mut frames, mut out) = (0, 0, Vec::new());
            for len in [3, 130, 3] {
                bytes += tallied.frame_small_uncounted(&vec![1; len], &mut out);
                frames += 1;
            }
            tallied.count_frames(frames, bytes);
            assert_eq!(
                tallied.counters.bytes_out.load(Ordering::Relaxed),
                out.len() as i64
            );
            assert_eq!(tallied.counters.sent.load(Ordering::Relaxed), 3);
        }
    }

    /// What a small frame costs by each path, for the pull request's numbers: run with
    /// `cargo test --release -p horizon-protocol --lib -- --ignored --nocapture frame_cost`.
    #[test]
    #[ignore = "daily"]
    fn frame_cost() {
        let body = vec![0x2Fu8; 50];
        let n = 2_000_000;
        let time = |name: &str, f: &mut dyn FnMut(&mut ConnWriter, &mut Vec<u8>)| {
            let mut w = writer(false);
            let mut out = Vec::new();
            let start = Instant::now();
            for i in 0..n {
                if i % 4096 == 0 {
                    out.clear();
                }
                f(&mut w, &mut out);
            }
            println!(
                "{name}: {:.1} ns a frame",
                start.elapsed().as_nanos() as f64 / n as f64
            );
        };
        time("general (contents, then frame_into)", &mut |w, out| {
            let contents = w.contents(&body).unwrap();
            w.frame_into(&contents, out);
        });
        time("in place (frame_small_into)", &mut |w, out| {
            w.frame_small_into(&body, out);
        });
        // Counted once for each run of 256 frames, as `frame_drain` does.
        let mut tally = (0, 0);
        time("in place, counted once a run", &mut |w, out| {
            tally.1 += w.frame_small_uncounted(&body, out);
            tally.0 += 1;
            if tally.0 == 256 {
                w.count_frames(tally.0, tally.1);
                tally = (0, 0);
            }
        });
    }

    fn peer(c: &Connection) -> SocketAddr {
        match &c.reader.stream {
            Stream::Tcp(s) => s.peer_addr().unwrap(),
            Stream::Memory(_) | Stream::Detached => panic!("not a socket"),
        }
    }

    /// Binds `[::1]`, or `None` where the machine has no IPv6 loopback.
    fn ipv6_loopback() -> Option<TcpListener> {
        let listener = TcpListener::bind("[::1]:0");
        if listener.is_err() {
            eprintln!("skipped: no IPv6 loopback");
        }
        listener.ok()
    }

    #[test]
    #[ignore = "daily"]
    fn connects_to_ipv4_although_the_resolver_lists_ipv6_first() {
        // Both listen, as with a server whose IPv6 address accepts and then resets.
        let Some(v6_listener) = ipv6_loopback() else {
            return;
        };
        let v4_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let v6 = v6_listener.local_addr().unwrap();
        let v4 = v4_listener.local_addr().unwrap();
        let c =
            Connection::connect_addresses("test", vec![v6, v4], Duration::from_secs(5)).unwrap();
        assert_eq!(peer(&c), v4);
    }

    #[test]
    #[ignore = "daily"]
    fn falls_back_to_ipv6_when_ipv4_refuses() {
        let Some(v6_listener) = ipv6_loopback() else {
            return;
        };
        let v6 = v6_listener.local_addr().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let c = Connection::connect_addresses("test", vec![v6, closed], Duration::from_secs(5))
            .unwrap();
        assert_eq!(peer(&c), v6);
    }

    #[test]
    #[ignore = "daily"]
    fn a_dead_address_does_not_hold_up_the_next() {
        // A controlled pending dial cannot be intercepted by a VPN or proxy.
        let held_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = held_listener.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let live = listener.local_addr().unwrap();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entered = pending.clone();
        let start = Instant::now();
        let c = Connection::connect_addresses_with(
            "test",
            vec![dead, live],
            Duration::from_secs(10),
            move |addr, timeout| {
                if addr == dead {
                    entered.store(true, Ordering::SeqCst);
                    let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
                    Err(std::io::ErrorKind::TimedOut.into())
                } else {
                    TcpStream::connect_timeout(&addr, timeout)
                }
            },
        )
        .unwrap();
        drop(release);
        assert!(pending.load(Ordering::SeqCst));
        assert_eq!(peer(&c), live);
        assert!(
            start.elapsed() >= ATTEMPT_DELAY && start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    #[ignore = "daily"]
    fn every_failure_reports_the_first_address() {
        let closed = |_| {
            TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
        };
        let error = |host, addrs| {
            Connection::connect_addresses(host, addrs, Duration::from_secs(5))
                .err()
                .unwrap()
                .to_string()
        };
        let refused = error("test", (0..3).map(closed).collect());
        assert!(refused.starts_with("Connection refused"), "{refused}");
        assert_eq!(error("nowhere", Vec::new()), "Unknown host nowhere");
    }

    #[test]
    fn an_address_list_with_no_host_is_an_unknown_host() {
        let unknown = Connection::connect_addresses("nowhere", Vec::new(), Duration::from_secs(5))
            .err()
            .unwrap();
        assert!(unknown.is_unknown_host(), "{unknown}");
        assert_eq!(unknown.to_string(), "Unknown host nowhere");
        assert!(!Error::new("Connection refused: refused").is_unknown_host());
    }

    #[test]
    #[ignore = "daily"]
    fn a_silent_peer_times_out_and_a_closed_one_ends_the_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        let (server, _) = listener.accept().unwrap();
        c.reader
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let silent = c.recv().unwrap_err();
        assert!(silent.is_timed_out(), "{silent}");
        assert_eq!(silent.to_string(), "Timed out");
        drop(server);
        let closed = c.recv().unwrap_err();
        assert!(closed.is_end_of_stream(), "{closed}");
    }

    #[test]
    #[ignore = "daily"]
    fn loopback_with_compression_and_encryption() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut c = Connection::from_stream(stream).unwrap();
            let (id, payload) = c.recv().unwrap();
            assert_eq!((id, payload.as_slice()), (0, &b"plain"[..]));
            c.enable_encryption(&[7; 16]);
            c.set_compression(64);
            let (id, payload) = c.recv().unwrap();
            assert_eq!((id, payload.len()), (5, 1000));
            let mut body = vec![9];
            body.extend_from_slice(b"reply");
            c.send(&body).unwrap();
        });
        let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        let mut body = vec![0];
        body.extend_from_slice(b"plain");
        c.send(&body).unwrap();
        c.enable_encryption(&[7; 16]);
        c.set_compression(64);
        let mut big = vec![5];
        big.extend(std::iter::repeat_n(3u8, 1000));
        c.send(&big).unwrap();
        let (id, payload) = c.recv().unwrap();
        assert_eq!((id, payload.as_slice()), (9, &b"reply"[..]));
        server.join().unwrap();
    }

    #[test]
    fn fragmented_plain_frame_header_and_following_packet() {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        let payload: Vec<u8> = (0..300).map(|i| i as u8).collect();
        let mut body = vec![0xac, 0x02]; // Packet id 300, two-byte VarInt.
        body.extend_from_slice(&payload);
        let mut framed = frame::encode(&body, None).unwrap();
        framed.extend(frame::encode(&[7, 9, 8], None).unwrap());

        for chunk in [&framed[..1], &framed[1..2]] {
            let mut input = chunk;
            assert_eq!(
                connection.reader.read_from(&mut input).unwrap(),
                chunk.len()
            );
            assert!(connection.reader.buffered().unwrap().is_none());
        }
        assert_eq!(
            connection.reader.next_header().unwrap(),
            Some((2, body.len()))
        );
        let mut remaining = &framed[2..];
        assert_eq!(
            connection.reader.read_from(&mut remaining).unwrap(),
            framed.len() - 2
        );
        assert_eq!(connection.reader.buffered().unwrap(), Some((300, payload)));
        assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
        assert!(connection.reader.buffered().unwrap().is_none());
        assert_eq!(
            connection.reader.counters.received.load(Ordering::Relaxed),
            2
        );
    }

    #[test]
    fn a_drained_reader_releases_a_burst_sized_buffer() {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        let big: Vec<u8> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
        let mut body = vec![0xac, 0x02]; // Packet id 300, two-byte VarInt.
        body.extend_from_slice(&big);
        let framed = frame::encode(&body, None).unwrap();
        assert!(framed.len() > (1 << 20));
        let mut input = &framed[..];
        while connection.reader.read_from(&mut input).unwrap() > 0 {}
        assert!(
            connection.reader.buffer.capacity() > (1 << 20),
            "the burst was buffered whole"
        );
        assert_eq!(connection.reader.buffered().unwrap(), Some((300, big)));
        assert_eq!(
            connection.reader.buffer.capacity(),
            0,
            "a drained burst buffer is released, not retained for the connection's life"
        );
        // The next frame after the release still decodes byte for byte.
        let small = frame::encode(&[7, 9, 8], None).unwrap();
        let mut small_input = &small[..];
        while connection.reader.read_from(&mut small_input).unwrap() > 0 {}
        assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
    }

    #[test]
    fn a_buffer_at_or_below_the_release_capacity_is_kept_when_drained() {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        let body: Vec<u8> = std::iter::once(42)
            .chain((0..256_000).map(|i| (i % 251) as u8))
            .collect();
        let framed = frame::encode(&body, None).unwrap();
        assert!(framed.len() <= (1 << 20));
        let mut input = &framed[..];
        while connection.reader.read_from(&mut input).unwrap() > 0 {}
        let capacity = connection.reader.buffer.capacity();
        assert!(capacity > 0 && capacity <= RELEASE_CAPACITY, "{capacity}");
        assert_eq!(
            connection
                .reader
                .buffered()
                .unwrap()
                .map(|(id, p)| (id, p.len())),
            Some((42, 256_000))
        );
        assert_eq!(
            connection.reader.buffer.capacity(),
            capacity,
            "at or below the release capacity a drained buffer is kept"
        );
    }

    #[test]
    fn a_partially_consumed_buffer_is_not_released() {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        let big: Vec<u8> = (0..(1 << 20)).map(|i| (i % 251) as u8).collect();
        let mut body = vec![0xac, 0x02];
        body.extend_from_slice(&big);
        let mut framed = frame::encode(&body, None).unwrap();
        framed.extend(frame::encode(&[7, 9, 8], None).unwrap());
        let mut input = &framed[..];
        while connection.reader.read_from(&mut input).unwrap() > 0 {}
        let capacity = connection.reader.buffer.capacity();
        assert!(capacity > (1 << 20), "the burst was buffered whole");
        assert_eq!(connection.reader.buffered().unwrap(), Some((300, big)));
        assert_eq!(
            connection.reader.buffer.capacity(),
            capacity,
            "unconsumed bytes remain, so the buffer is kept"
        );
        assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
        assert_eq!(
            connection.reader.buffer.capacity(),
            0,
            "once the last buffered packet is taken the burst buffer is released"
        );
    }

    #[test]
    fn releasing_the_buffer_does_not_disturb_decryption() {
        let (pipe, _peer) = Pipe::pair();
        let mut connection = Connection::local(pipe);
        connection.reader.memory = false;
        connection.reader.threshold = Some(256);
        connection.reader.decrypt = Some(Cfb8::new(&[7; 16], &[9; 16]));
        let mut writer = writer(true);
        // Incompressible, so the framed contents themselves pass the release capacity.
        let mut seed = 0x1234_5678u32;
        let payload: Vec<u8> = (0..(1 << 20) + 4096)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 24) as u8
            })
            .collect();
        let mut body = vec![42u8];
        body.extend_from_slice(&payload);
        let contents = writer.contents(&body).unwrap();
        let mut framed = Vec::new();
        writer.frame_into(&contents, &mut framed);
        assert!(framed.len() > (1 << 20), "{}", framed.len());
        let mut input = &framed[..];
        while connection.reader.read_from(&mut input).unwrap() > 0 {}
        assert!(connection.reader.buffer.capacity() > (1 << 20));
        assert_eq!(connection.reader.buffered().unwrap(), Some((42, payload)));
        assert_eq!(connection.reader.buffer.capacity(), 0);
        // The cipher state is not in the buffer: the next encrypted packet still reads.
        let contents = writer.contents(&[7, 9, 8]).unwrap();
        let mut framed = Vec::new();
        writer.frame_into(&contents, &mut framed);
        let mut input = &framed[..];
        while connection.reader.read_from(&mut input).unwrap() > 0 {}
        assert_eq!(connection.reader.buffered().unwrap(), Some((7, vec![9, 8])));
    }

    #[test]
    fn malformed_frame_headers_preserve_read_and_error_behaviour() {
        for (header, message) in [
            (&[0_u8][..], "Frame length cannot be zero"),
            (&[0x80_u8, 0x80, 0x80][..], "length wider than 21 bits"),
        ] {
            let (pipe, _peer) = Pipe::pair();
            let mut connection = Connection::local(pipe);
            connection.reader.memory = false;
            let mut input = header;
            assert_eq!(
                connection.reader.read_from(&mut input).unwrap(),
                header.len()
            );
            assert!(input.is_empty());
            assert_eq!(
                connection.reader.next_header().unwrap_err().to_string(),
                message
            );

            // A malformed buffered header must not make read_from stop reading.
            let mut more = &[1_u8][..];
            assert_eq!(connection.reader.read_from(&mut more).unwrap(), 1);
            assert!(more.is_empty());
            assert_eq!(
                connection.reader.buffered().unwrap_err().to_string(),
                message
            );
        }
    }

    /// In-memory decoding only; not a network or whole-server benchmark.
    /// Run with cargo test --release -p horizon-protocol --lib
    /// packet_decoder_in_memory_microbenchmark -- --ignored --nocapture
    #[test]
    #[ignore = "manual release-mode microbenchmark"]
    fn packet_decoder_in_memory_microbenchmark() {
        use std::hint::black_box;
        const RUNS: usize = 4;
        const SAMPLES_PER_RUN: usize = 15;
        const PACKETS_PER_SAMPLE: usize = 10_000;

        for payload_len in [0, 48, 1024, 65_536] {
            let mut body = vec![0_u8]; // Packet id 0.
            body.extend(vec![0x2a; payload_len]);
            let frame = frame::encode(&body, None).unwrap();
            let mut run_medians = Vec::with_capacity(RUNS);

            for _ in 0..RUNS {
                let mut samples = Vec::with_capacity(SAMPLES_PER_RUN);
                for _ in 0..SAMPLES_PER_RUN {
                    let (pipe, _peer) = Pipe::pair();
                    let mut connection = Connection::local(pipe);
                    connection.reader.memory = false;
                    let started = Instant::now();

                    for _ in 0..PACKETS_PER_SAMPLE {
                        let mut input = frame.as_slice();
                        while !input.is_empty() {
                            assert!(connection.reader.read_from(&mut input).unwrap() > 0);
                        }
                        let (id, decoded) = connection.reader.buffered().unwrap().unwrap();
                        assert_eq!(id, 0);
                        assert_eq!(decoded.len(), payload_len);
                        black_box(decoded);
                    }
                    samples.push(started.elapsed().as_secs_f64() * 1e9 / PACKETS_PER_SAMPLE as f64);
                }
                samples.sort_by(f64::total_cmp);
                run_medians.push(samples[SAMPLES_PER_RUN / 2]);
            }
            run_medians.sort_by(f64::total_cmp);
            let median = (run_medians[1] + run_medians[2]) / 2.0;
            println!(
                "payload={payload_len} bytes: {median:.2} ns/packet (4 runs, 15 samples/run, 10000 packets/sample)"
            );
        }
    }

    #[test]
    fn local_pipe_carries_packets_and_closes() {
        let (a, b) = Pipe::pair();
        let server = std::thread::spawn(move || {
            let mut c = Connection::local(b);
            c.set_compression(64);
            let (id, payload) = c.recv().unwrap();
            assert_eq!((id, payload.len()), (5, 1000));
            c.send(&[9, 1, 2]).unwrap();
            let (_, writer) = c.split();
            writer.shutdown();
        });
        let mut c = Connection::local(a);
        c.set_compression(64);
        let mut big = vec![5];
        big.extend(std::iter::repeat_n(3u8, 1000));
        c.send(&big).unwrap();
        assert_eq!(c.recv().unwrap(), (9, vec![1, 2]));
        assert_eq!(c.reader.counters.sent.load(Ordering::Relaxed), 1);
        assert_eq!(c.reader.counters.received.load(Ordering::Relaxed), 1);
        server.join().unwrap();
        assert!(c.recv().is_err());
    }

    /// Packets from one byte to past the read size, compressed and
    /// encrypted, arrive whole and in order however the reads cut them.
    #[test]
    #[ignore = "daily"]
    fn packets_of_every_size_arrive_whole() {
        let (a, b) = Pipe::pair();
        let bodies: Vec<Vec<u8>> = (0..400u32)
            .map(|i| {
                let len = [1, 2, 63, 64, 65, 300, 4000, 70_000, 200_000][i as usize % 9];
                (0..len).map(|j| (j as u32 * 31 + i) as u8 & 0x7f).collect()
            })
            .collect();
        let sent = bodies.clone();
        let server = std::thread::spawn(move || {
            let mut c = Connection::local(b);
            c.set_compression(64);
            c.enable_encryption(&[3; 16]);
            for body in &sent {
                c.send(body).unwrap();
            }
            c
        });
        let mut c = Connection::local(a);
        c.set_compression(64);
        c.enable_encryption(&[3; 16]);
        for body in &bodies {
            let (id, payload) = c.recv().unwrap();
            assert_eq!(id, i32::from(body[0]));
            assert_eq!(payload, body[1..]);
        }
        drop(server.join().unwrap());
    }

    #[test]
    fn dropping_a_pipe_end_closes_it() {
        let (a, b) = Pipe::pair();
        let mut c = Connection::local(a);
        drop(b);
        assert!(c.recv().is_err());
        assert!(c.send(&[1]).is_err());
    }

    #[test]
    fn local_pipe_read_times_out() {
        let (a, _b) = Pipe::pair();
        let mut c = Connection::local(a);
        c.reader
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        assert!(c.recv().is_err());
    }

    /// Encrypted bytes that arrive in the same read as the last plain packet
    /// are decrypted once encryption is enabled.
    #[test]
    #[ignore = "daily"]
    fn encrypted_bytes_read_before_enabling_encryption() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, both_sent) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
            c.send(&[0, 1, 2]).unwrap();
            c.enable_encryption(&[7; 16]);
            c.send(&[5, 4, 3]).unwrap();
            sent.send(c).unwrap();
        });
        let (stream, _) = listener.accept().unwrap();
        let mut c = Connection::from_stream(stream).unwrap();
        let _keep_open = both_sent.recv().unwrap();
        assert_eq!(c.recv().unwrap(), (0, vec![1, 2]));
        c.enable_encryption(&[7; 16]);
        assert_eq!(c.recv().unwrap(), (5, vec![4, 3]));
        client.join().unwrap();
    }

    /// A server may send a compressed frame that carries no packet: the
    /// uncompressed length is 0 and the frame holds nothing else. Vanilla
    /// skips it (its PacketDecoder only reads a packet from a readable
    /// buffer), so the client stays connected.
    #[test]
    #[ignore = "daily"]
    fn an_empty_compressed_frame_is_skipped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut c = Connection::from_stream(stream).unwrap();
            c.set_compression(64);
            // The empty frame: its length prefix, then the uncompressed
            // length 0 and nothing else.
            c.writer.send_contents(&[0]).unwrap();
            let mut body = vec![3];
            body.extend_from_slice(b"after");
            c.writer.send(&body).unwrap();
        });
        let mut c = Connection::connect("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        c.set_compression(64);
        let (id, payload) = c.recv().unwrap();
        assert_eq!((id, payload.as_slice()), (3, &b"after"[..]));
        server.join().unwrap();
    }

    /// A connection over one end of a [`Pipe`] that frames as the network
    /// does (VarInt lengths, compression), not as the in-memory transport.
    fn network_pipe(pipe: Pipe) -> Connection {
        let mut c = Connection::local(pipe);
        c.reader.memory = false;
        c.writer.memory = false;
        c
    }

    /// A body of `len` bytes (its id first) that does not compress to nothing.
    fn body_of(id: u8, len: usize) -> Vec<u8> {
        let mut body = vec![id];
        body.extend((1..len).map(|i| (i * 31 % 251) as u8));
        body
    }

    /// The frame a framed read gives is, byte for byte, the frame's contents
    /// the sender wrote, for bodies around the threshold and far past it, with
    /// encryption on; a body under the threshold has none.
    #[test]
    fn a_framed_read_gives_the_frame_as_it_was_sent() {
        let (a, b) = Pipe::pair();
        let lens = [1, 2, 63, 64, 65, 300, 4000, 70_000, 200_000];
        let mut sender = network_pipe(b);
        sender.set_compression(64);
        sender.enable_encryption(&[5; 16]);
        let mut c = network_pipe(a);
        c.set_compression(64);
        c.enable_encryption(&[5; 16]);
        for (i, &len) in lens.iter().enumerate() {
            let body = body_of(i as u8 + 1, len);
            let sent = frame::contents(&body, Some(64)).unwrap();
            sender.writer.send_contents(&sent).unwrap();
            let got = c.reader.recv_framed().unwrap();
            assert_eq!((got.id, &got.payload[..]), (i32::from(body[0]), &body[1..]));
            let expected = (len >= 64).then_some(sent);
            assert_eq!(got.compressed, expected, "body of {len} bytes");
        }
        assert_eq!(
            c.reader.counters.received.load(Ordering::Relaxed),
            lens.len() as i64
        );
    }

    /// With compression off no frame is compressed, so none is given.
    #[test]
    fn no_frame_with_compression_off() {
        let (a, b) = Pipe::pair();
        let mut sender = network_pipe(b);
        let mut c = network_pipe(a);
        let lens = [1, 300, 70_000];
        // The largest frame is more than the pipe holds: it is sent while read.
        let sending = std::thread::spawn(move || {
            for len in lens {
                sender.send(&body_of(4, len)).unwrap();
            }
        });
        for len in lens {
            let body = body_of(4, len);
            let got = c.reader.recv_framed().unwrap();
            assert_eq!(
                got,
                Framed {
                    id: 4,
                    payload: body[1..].to_vec(),
                    compressed: None
                }
            );
        }
        sending.join().unwrap();
    }

    /// Framed and plain reads mixed on one stream that arrives 7 bytes at a
    /// time, compressed and encrypted, with empty frames between the packets:
    /// each read gives the next packet, the framed ones with their frame, and
    /// the empty frames are skipped and not counted.
    #[test]
    fn framed_and_plain_reads_mix_on_a_stream_cut_in_pieces() {
        let (a, b) = Pipe::pair();
        let mut sender = network_pipe(b);
        sender.set_compression(64);
        sender.enable_encryption(&[9; 16]);
        let bodies: Vec<Vec<u8>> = [3, 70, 64, 500, 1, 63, 9000, 65]
            .iter()
            .enumerate()
            .map(|(i, &len)| body_of(i as u8 + 1, len))
            .collect();
        let mut stream = Vec::new();
        let mut sent = Vec::new();
        for body in &bodies {
            sender.writer.frame_into(&[0], &mut stream);
            let contents = frame::contents(body, Some(64)).unwrap();
            sender.writer.frame_into(&contents, &mut stream);
            sent.push(contents);
        }
        let mut c = network_pipe(a);
        c.set_compression(64);
        c.enable_encryption(&[9; 16]);
        let mut got = Vec::new();
        for piece in stream.chunks(7) {
            assert_eq!(c.reader.read_from(&mut &piece[..]).unwrap(), piece.len());
            loop {
                let next = if got.len() % 2 == 0 {
                    c.reader.buffered_framed().unwrap()
                } else {
                    let plain = c.reader.buffered().unwrap();
                    plain.map(|(id, payload)| Framed {
                        id,
                        payload,
                        compressed: None,
                    })
                };
                match next {
                    Some(packet) => got.push(packet),
                    None => break,
                }
            }
        }
        assert_eq!(got.len(), bodies.len());
        for (i, ((packet, body), contents)) in got.iter().zip(&bodies).zip(&sent).enumerate() {
            assert_eq!(
                (packet.id, &packet.payload[..]),
                (i32::from(body[0]), &body[1..])
            );
            let framed = i % 2 == 0 && body.len() >= 64;
            assert_eq!(
                packet.compressed.as_ref(),
                framed.then_some(contents),
                "packet {i}"
            );
        }
        assert_eq!(
            c.reader.counters.received.load(Ordering::Relaxed),
            bodies.len() as i64
        );
    }

    /// A detached reader fed with `read_from`: the frame the caller holds is
    /// its own copy, unchanged while the reader's buffer is moved, grown and
    /// refilled for the next packets.
    #[test]
    fn a_held_frame_outlives_the_buffer_moving() {
        let (a, b) = Pipe::pair();
        let mut sender = network_pipe(b);
        sender.set_compression(64);
        let mut c = network_pipe(a);
        c.set_compression(64);
        let (_socket, mut reader, _writer) = c.detach();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut noise = |len: usize| -> Vec<u8> {
            (0..len)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                })
                .collect()
        };
        let first = [vec![1], noise(1000)].concat();
        let second = [vec![2], noise(300_000)].concat();
        let first_sent = frame::contents(&first, Some(64)).unwrap();
        let mut stream = Vec::new();
        sender.writer.frame_into(&first_sent, &mut stream);
        let second_at = stream.len();
        let second_sent = frame::contents(&second, Some(64)).unwrap();
        sender.writer.frame_into(&second_sent, &mut stream);

        // The first frame and 3 bytes of the second: the reader keeps those 3
        // at the end of its buffer.
        let mut input = &stream[..second_at + 3];
        while !input.is_empty() {
            reader.read_from(&mut input).unwrap();
        }
        let held = reader.buffered_framed().unwrap().expect("the first packet");
        assert!(reader.buffered_framed().unwrap().is_none());
        // The rest is far larger than the buffer: it is moved to the front and grown.
        let mut input = &stream[second_at + 3..];
        while !input.is_empty() {
            reader.read_from(&mut input).unwrap();
        }
        let next = reader
            .buffered_framed()
            .unwrap()
            .expect("the second packet");
        assert_eq!((next.id, &next.payload[..]), (2, &second[1..]));
        assert_eq!(next.compressed, Some(second_sent));
        assert_eq!((held.id, &held.payload[..]), (1, &first[1..]));
        assert_eq!(held.compressed, Some(first_sent));
    }

    /// Frames that lie about their size, or declare one under the threshold,
    /// are refused by the framed reads with the error `recv` and `buffered`
    /// give, and counted as they are.
    #[test]
    fn framed_reads_refuse_what_recv_refuses() {
        let body = body_of(1, 200);
        let sent = frame::contents(&body, Some(64)).unwrap();
        let mut size_bytes = Vec::new();
        crate::buf::write_varint(&mut size_bytes, body.len() as i32);
        let stream = &sent[size_bytes.len()..];
        let declaring = |size: i32| {
            let mut contents = Vec::new();
            crate::buf::write_varint(&mut contents, size);
            contents.extend_from_slice(stream);
            contents
        };
        let small = frame::contents(&body_of(1, 10), Some(1)).unwrap();
        let cases = [
            (declaring(150), "Badly compressed packet"),
            (declaring(250), "Badly compressed packet"),
            (
                declaring(frame::MAX_UNCOMPRESSED as i32 + 1),
                "protocol maximum",
            ),
            (small, "below server threshold of 64"),
        ];
        for (contents, message) in cases {
            let refusals: Vec<(String, i64)> = (0..4)
                .map(|how| {
                    let (a, b) = Pipe::pair();
                    let mut sender = network_pipe(b);
                    sender.set_compression(64);
                    sender.writer.send_contents(&contents).unwrap();
                    let mut c = network_pipe(a);
                    c.set_compression(64);
                    let counters = c.reader.counters.clone();
                    let error = match how {
                        0 => c.reader.recv().unwrap_err(),
                        1 => c.reader.recv_framed().unwrap_err(),
                        _ => {
                            let mut bytes = Vec::new();
                            sender.writer.frame_into(&contents, &mut bytes);
                            let (_, mut reader, _) = c.detach();
                            reader.read_from(&mut &bytes[..]).unwrap();
                            if how == 2 {
                                reader.buffered().unwrap_err()
                            } else {
                                reader.buffered_framed().unwrap_err()
                            }
                        }
                    };
                    let received = counters.received.load(Ordering::Relaxed);
                    (error.to_string(), received)
                })
                .collect();
            assert!(refusals[0].0.contains(message), "{}", refusals[0].0);
            assert!(refusals.iter().all(|r| *r == refusals[0]), "{refusals:?}");
        }
    }

    /// A login disconnect (id 0) whose text is long enough to be compressed.
    fn login_disconnect() -> Vec<u8> {
        let mut w = crate::buf::Writer::new();
        w.varint(crate::ids::login::clientbound::LOGIN_DISCONNECT);
        w.string(&format!(
            "{{\"text\":\"{}\"}}",
            "closed for the night ".repeat(8)
        ));
        w.data
    }
    /// A login hello (id 0) from a player.
    fn login_hello() -> Vec<u8> {
        let mut w = crate::buf::Writer::new();
        w.varint(crate::ids::login::serverbound::HELLO);
        w.string("Kim_the_long_one");
        w.data.extend_from_slice(&[7; 16]);
        w.data
    }
    /// A connection to a server of an older release, past its handshake (in login), and the
    /// server's end of the pipe.
    fn adapted() -> (Connection, Connection) {
        let (a, b) = Pipe::pair();
        let mut c = network_pipe(a);
        c.adapt(crate::adapter::ServerVersion::V26_2);
        let mut intention = crate::buf::Writer::new();
        intention.varint(crate::ids::handshake::serverbound::INTENTION);
        intention.varint(crate::PROTOCOL_VERSION);
        intention.string("localhost");
        intention.u16(25565);
        intention.varint(2);
        c.send(&intention.data).unwrap();
        c.set_compression(16);
        let mut server = network_pipe(b);
        assert_eq!(server.recv().unwrap().0, 0, "the handshake");
        server.set_compression(16);
        (c, server)
    }

    /// `recv_framed` on a connection that renumbers what arrives gives no frame, a version
    /// adapter's packet or an older client's: the packet it returns is not the frame's.
    #[test]
    fn recv_framed_gives_no_frame_for_a_renumbered_packet() {
        let (mut c, mut server) = adapted();
        server.send(&login_disconnect()).unwrap();
        let got = c.reader.recv_framed().unwrap();
        assert_eq!(got.id, crate::ids::login::clientbound::LOGIN_DISCONNECT);
        assert_eq!(got.compressed, None, "a version adapter's packet");

        let (a, b) = Pipe::pair();
        let mut client = network_pipe(b);
        client.set_compression(16);
        let mut c = network_pipe(a);
        c.serve_older(crate::adapter::ServerVersion::V26_2);
        c.set_compression(16);
        client.send(&login_hello()).unwrap();
        let got = c.reader.recv_framed().unwrap();
        assert_eq!(got.id, crate::ids::login::serverbound::HELLO);
        assert_eq!(got.compressed, None, "an older client's packet");
    }

    /// `buffered_framed` follows `buffered`: an older client's packet (renumbered) has no frame;
    /// with a version adapter, which `buffered` does not apply, the packet comes as it arrived and
    /// so does its frame.
    #[test]
    fn buffered_framed_gives_a_frame_only_for_a_packet_as_it_arrived() {
        let (a, b) = Pipe::pair();
        let mut client = network_pipe(b);
        client.set_compression(16);
        let mut c = network_pipe(a);
        c.serve_older(crate::adapter::ServerVersion::V26_2);
        c.set_compression(16);
        let mut bytes = Vec::new();
        let hello = login_hello();
        client
            .writer
            .frame_into(&frame::contents(&hello, Some(16)).unwrap(), &mut bytes);
        let (_, mut reader, _) = c.detach();
        reader.read_from(&mut &bytes[..]).unwrap();
        let got = reader.buffered_framed().unwrap().expect("the hello");
        assert_eq!(got.id, crate::ids::login::serverbound::HELLO);
        assert_eq!(got.compressed, None, "an older client's packet");

        let (c, mut server) = adapted();
        let disconnect = login_disconnect();
        let sent = frame::contents(&disconnect, Some(16)).unwrap();
        let mut bytes = Vec::new();
        server.writer.frame_into(&sent, &mut bytes);
        let (_, mut reader, _) = c.detach();
        reader.read_from(&mut &bytes[..]).unwrap();
        let got = reader.buffered_framed().unwrap().expect("the disconnect");
        assert_eq!((got.id, &got.payload[..]), (0, &disconnect[1..]));
        assert_eq!(
            got.compressed,
            Some(sent),
            "a version adapter's packet, unchanged"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn tcp_stream_enables_nodelay_and_keepalive() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _server = listener.accept().unwrap();
        assert!(Connection::from_stream(stream).is_ok());
    }
}
