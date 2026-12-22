//! The Minecraft Java Edition network protocol (of the version in `horizon_core::version`):
//! primitive codecs, framing, compression, encryption, and typed packets for
//! every connection state, shared by the Horizon client and (later) server.
// `deny`, not `forbid`: crypto/blocks.rs allows the ARMv8 AES intrinsics, nothing else.
#![deny(unsafe_code)]
pub mod adapter;
pub mod anvil_cost;
pub mod attachment_sync;
pub mod buf;
pub mod chunk;
pub mod connection;
pub mod crypto;
pub mod custom_book;
pub mod entity_data;
pub mod fixture;
pub mod frame;
pub mod general_entity;
pub mod hash_ops;
pub mod head_rotation_sync;
pub mod ids;
pub mod item;
pub mod login_client;
pub mod login_server;
pub mod map_custom_data;
pub mod menu_extra;
pub mod menu_extra_inventory;
pub mod mod_list;
pub mod mod_particle_data;
pub mod packets;
pub mod passage_sync;
pub mod payload_negotiation;
pub mod places;
pub mod player_displacement;
pub mod quiet;
pub mod registry;
mod resolver;
pub use resolver::server_redirect;

/// Resolves a Minecraft server host to socket addresses, including named or numeric IPv6 scopes.
/// Status pings use this without performing an SRV lookup.
pub fn resolve_server_addresses(host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>> {
    resolver::resolve_addresses(host, port)
}

pub mod rsa;
pub mod secure_chat;
pub mod server_status;
pub mod servers;
pub mod text;
pub mod viewed_levels;

/// SharedConstants.getProtocolVersion().
pub const PROTOCOL_VERSION: i32 = horizon_core::version::PROTOCOL_VERSION;
/// The game version servers report in their status.
pub const GAME_VERSION: &str = horizon_core::VANILLA_VERSION;

/// Connection protocol states (ConnectionProtocol).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Handshake,
    Status,
    Login,
    Configuration,
    Play,
}
/// PacketFlow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Clientbound,
    Serverbound,
}

/// A malformed or unsupported packet, or a failed connection. The second field
/// classifies the failures callers act on; a unit variant costs no size, which
/// matters here: `Error` rides in every recursive decode frame, and growing it
/// overflowed `deeply_nested_bundles_still_decode`'s network stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String, Option<SizeRefusal>);
#[derive(Clone, Debug, PartialEq, Eq)]
enum SizeRefusal {
    Payload(packets::custom_payload::PayloadTooLarge),
    Frame(frame::FrameTooLarge),
    /// The server's host name has no addresses (`ServerNameResolver.resolveAddress` empty).
    UnknownHost,
}
impl Error {
    const TIMED_OUT: &str = "Timed out";
    const END_OF_STREAM: &str = "Connection closed by the server";
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into(), None)
    }
    /// A directional custom payload exceeded its body capacity.
    pub fn payload_too_large(id: &str, size: usize, limit: usize) -> Self {
        let detail = packets::custom_payload::PayloadTooLarge {
            id: id.into(),
            size,
            limit,
        };
        Self(
            format!("PayloadTooLarge {{ id: {id}, size: {size}, limit: {limit} }}"),
            Some(SizeRefusal::Payload(detail)),
        )
    }
    /// Structured size refusal, retained for callers that expose their own error vocabulary.
    pub fn payload_limit(&self) -> Option<&packets::custom_payload::PayloadTooLarge> {
        match &self.1 {
            Some(SizeRefusal::Payload(detail)) => Some(detail),
            _ => None,
        }
    }
    /// A packet cannot fit the connection's framing or compression pipeline.
    pub fn frame_too_large(detail: frame::FrameTooLarge) -> Self {
        Self(
            format!("FrameTooLarge {detail:?}"),
            Some(SizeRefusal::Frame(detail)),
        )
    }
    /// Structured whole-packet refusal, before any bytes are written.
    pub fn frame_limit(&self) -> Option<&frame::FrameTooLarge> {
        match &self.1 {
            Some(SizeRefusal::Frame(detail)) => Some(detail),
            _ => None,
        }
    }
    /// The read timeout passed with nothing received (netty's
    /// `ReadTimeoutException`, which `Connection.exceptionCaught` reports as
    /// `disconnect.timeout`).
    pub fn timed_out() -> Self {
        Self::new(Self::TIMED_OUT)
    }
    pub fn is_timed_out(&self) -> bool {
        self.0 == Self::TIMED_OUT
    }
    /// The peer closed the stream (`Connection.channelInactive`).
    pub fn end_of_stream() -> Self {
        Self::new(Self::END_OF_STREAM)
    }
    pub fn is_end_of_stream(&self) -> bool {
        self.0 == Self::END_OF_STREAM
    }
    /// A packet body's NBT that could not be read, named by its packet as vanilla's
    /// `IdDispatchCodec.decode` names it ("Failed to decode packet '...'"), so the disconnect
    /// says which packet carried it. Other decode errors keep their text.
    pub fn in_packet(self, ids: &str, variant: &str) -> Self {
        if !self.0.starts_with(buf::NBT_ERROR) {
            return self;
        }
        let packet = buf::packet_label(ids, variant);
        Self(
            format!("Failed to decode packet '{packet}': {}", self.0),
            self.1,
        )
    }
    /// A host name that resolved to no address: vanilla's empty
    /// `ServerNameResolver.resolveAddress`, which a join shows as
    /// `disconnect.unknownHost` and the server list as `cannot_connect` (via
    /// `ServerStatusPinger.onPingFailed`). `detail` is the resolver's message, for logs.
    pub fn unknown_host(host: &str, detail: Option<&dyn std::fmt::Display>) -> Self {
        let text = match detail {
            Some(detail) => format!("Unknown host {host}: {detail}"),
            None => format!("Unknown host {host}"),
        };
        Self(text, Some(SizeRefusal::UnknownHost))
    }
    pub fn is_unknown_host(&self) -> bool {
        matches!(self.1, Some(SizeRefusal::UnknownHost))
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::new(e.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Engine-owned packet allocation accounting.
pub mod retained;
