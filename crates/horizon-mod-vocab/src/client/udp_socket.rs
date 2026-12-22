//! Client mod UDP datagram sockets (`ClientHost::open_udp_socket`): a voice-chat style
//! transport beside the game connection, whose custom payload route covers handshakes only.
use crate::wire::{Reader, Wire, WireError, Writer};
use crate::{AccessRefusal, NoBackend};
use std::sync::Arc;

/// Largest datagram a mod socket sends or receives; larger sends are refused and larger
/// incoming datagrams are truncated by the receive buffer, as UDP itself allows.
pub const MAX_UDP_DATAGRAM: usize = 2048;
/// Most datagrams one `poll` call returns, so a flood cannot monopolise a tick.
pub const MAX_UDP_POLL: usize = 64;
/// Most sockets one mod may hold open at once.
pub const MAX_UDP_SOCKETS_PER_MOD: usize = 4;

/// One received datagram and where it came from.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct UdpDatagram {
    /// Source address as `host:port` text.
    pub source: String,
    /// The datagram bytes, at most [`MAX_UDP_DATAGRAM`].
    pub bytes: Vec<u8>,
}

impl UdpDatagram {
    /// One received datagram from `source` (`host:port` text) with its bytes.
    pub fn new(source: String, bytes: Vec<u8>) -> Self {
        Self { source, bytes }
    }
}

/// Why `ClientHost::open_udp_socket` refused to open a socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum UdpRefusal {
    /// The calling mod's own manifest does not declare `[native] udp_socket`.
    NotPermitted,
    /// The mod already holds [`MAX_UDP_SOCKETS_PER_MOD`] open sockets.
    TooManySockets,
    /// The operating system refused the bind.
    BindFailed,
    /// Sockets are unavailable on this side, phase, host, or without a calling mod.
    Unavailable,
}

impl std::fmt::Display for UdpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPermitted => f.write_str("the mod does not declare [native] udp_socket"),
            Self::TooManySockets => f.write_str("too many open mod UDP sockets"),
            Self::BindFailed => f.write_str("the UDP socket could not be bound"),
            Self::Unavailable => f.write_str("UDP sockets are unavailable in this context"),
        }
    }
}

impl std::error::Error for UdpRefusal {}

impl NoBackend for UdpRefusal {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl AccessRefusal for UdpRefusal {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

/// Why a datagram was not sent. Nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum UdpSendError {
    /// The destination did not resolve to a socket address.
    BadDestination,
    /// The datagram is larger than [`MAX_UDP_DATAGRAM`].
    TooLarge,
    /// The socket is closed.
    Closed,
    /// The operating system refused the send.
    Failed,
    /// The send could not run (a wasm mod's call that is stopped, busy or out of scope).
    Unavailable,
}

impl From<(crate::Identifier, String)> for UdpSendError {
    fn from(_: (crate::Identifier, String)) -> Self {
        Self::Unavailable
    }
}

/// The game's side of an open client UDP socket. Mods interact with it through
/// [`UdpSocketRef`]; a wasm mod holds it by id across the wire boundary.
pub trait UdpDatagramSocket: Send + Sync + 'static {
    /// The bound local address as `host:port` text, empty once closed.
    fn local_addr(&self) -> String;
    /// Send one datagram to `destination` (`host:port`; the host is resolved per send).
    /// Returns the bytes sent.
    fn send_to(&self, destination: &str, bytes: &[u8]) -> Result<u32, UdpSendError>;
    /// Drain up to [`MAX_UDP_POLL`] waiting datagrams without blocking; empty when none
    /// are waiting or the socket is closed.
    fn poll(&self) -> Vec<UdpDatagram>;
    /// Whether the socket is closed.
    fn is_closed(&self) -> bool;
    /// Close the socket and release its port. Later sends refuse with `Closed`.
    fn close(&self);
}
crate::wire::wire_handlers::handler!(dyn UdpDatagramSocket, "UdpDatagramSocket");

/// A held handle to an open client UDP socket (`ClientHost::open_udp_socket`).
///
/// Native mods may send this handle to another thread and poll or send without waiting
/// on the game thread. Dropping the last handle closes the socket.
// no wire: the alias uses the handler's held Arc slot, not a separate value codec.
pub type UdpSocketRef = Arc<dyn UdpDatagramSocket>;

impl std::fmt::Debug for dyn UdpDatagramSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpSocketRef")
            .field("local_addr", &self.local_addr())
            .field("closed", &self.is_closed())
            .finish()
    }
}
