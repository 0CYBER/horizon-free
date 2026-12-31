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

mod dial;
mod forward;
pub use forward::ForwardScratch;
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
        // Winsock's shutdown leaves a send that is already waiting in place until its own write
        // timeout: cancel the socket's pending calls too, so closing ends them as on Unix (#32061).
        #[cfg(windows)]
        if let Stream::Tcp(socket) = &self.0 {
            cancel_pending_io(socket);
        }
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "CancelIoEx has no safe wrapper in std")]
fn cancel_pending_io(socket: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    // SAFETY: the handle belongs to `socket`, which is borrowed for the whole call, and a null
    // OVERLAPPED asks for every call pending on it. It fails when nothing is pending, which leaves
    // nothing to do.
    unsafe {
        windows_sys::Win32::System::IO::CancelIoEx(socket.as_raw_socket() as _, std::ptr::null());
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
        if addrs.is_empty() {
            return Err(Error::unknown_host(host, None));
        }
        let stream = dial::connect(addrs, timeout)
            .map_err(|e| Error::new(format!("Connection refused: {e}")))?;
        Self::from_stream(stream)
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
    /// `SessionCommonInfo.protocolVersion`: both ends make the login's keys with the protocol number the
    /// handshake stated, so with an older release at the other end it is that release's.
    pub fn session_protocol(&self) -> i32 {
        self.older_server()
            .or(self.older_client())
            .unwrap_or_default()
            .protocol()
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
        let mut got = 0;
        while got < len {
            self.wait_within_deadline()?;
            match self.stream.read(&mut out[got..]) {
                Ok(0) => return Err(Error::end_of_stream()),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(read_failed(e)),
            }
        }
        Ok(out)
    }
    /// The next read of the socket waits no longer than what is left of [`Self::set_deadline`].
    fn wait_within_deadline(&self) -> Result<()> {
        if let Some((at, read)) = self.deadline {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::timed_out());
            }
            self.stream.set_read_timeout(Some(left.min(read)))?;
        }
        Ok(())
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
        self.recv_with(false, &mut Vec::new())
            .map(|(id, payload, _)| (id, payload))
    }
    /// Like [`Self::recv`], replacing the caller's owned payload and returning
    /// the id. Reuse small allocations for plain packets. On error the payload
    /// is empty.
    pub fn recv_into(&mut self, payload: &mut Vec<u8>) -> Result<i32> {
        // Don't keep a large packet per idle connection while waiting for input.
        if payload.capacity() > 4096 || self.adapter.is_some() || self.older_client.is_some() {
            *payload = Vec::new();
        }
        payload.clear();
        let (id, bytes, _) = self.recv_with(false, payload)?;
        *payload = bytes;
        Ok(id)
    }
    /// [`Self::recv`], with the frame: read, inflated and checked as `recv`
    /// does, and counted the same.
    pub fn recv_framed(&mut self) -> Result<Framed> {
        self.recv_with(true, &mut Vec::new()).map(Framed::from)
    }
    /// [`Self::buffered`], with the frame.
    pub fn buffered_framed(&mut self) -> Result<Option<Framed>> {
        Ok(self.buffered_with(true)?.map(Framed::from))
    }
    /// [`Self::recv`], keeping a compressed frame's contents when `keep_frame`
    /// is set and no adapter renumbers what arrives.
    fn recv_with(&mut self, keep_frame: bool, spare: &mut Vec<u8>) -> Result<Packet> {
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
            match self.next(keep_frame, spare)? {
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
            match self.next(keep_frame, &mut Vec::new())? {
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
    fn next(&mut self, keep_frame: bool, spare: &mut Vec<u8>) -> Result<Next> {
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
        let packet = self.packet(frame, keep_frame, spare)?;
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
        spare: &mut Vec<u8>,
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
                let bytes = &body[r.position()..];
                let payload = if spare.capacity() >= bytes.len() {
                    spare.extend_from_slice(bytes);
                    std::mem::take(spare)
                } else {
                    bytes.to_vec()
                };
                Ok(Some((id, payload, None)))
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
        self.wait_within_deadline()?;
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
            Err(e) => Err(read_failed(e)),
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
/// A read of the socket that failed. The read timeout passing is [`Error::timed_out`]: Windows
/// reports it as TimedOut, Unix as WouldBlock.
fn read_failed(e: std::io::Error) -> Error {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    match e.kind() {
        TimedOut | WouldBlock => Error::timed_out(),
        _ => e.into(),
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
mod deadline_tests;

#[cfg(test)]
mod tests;
