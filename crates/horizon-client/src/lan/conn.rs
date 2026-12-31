//! One accepted connection: handshake, status ping, login (offline, or online
//! with encryption and the session service's verdict) and the
//! configuration phase (ServerStatusPacketListenerImpl,
//! ServerLoginPacketListenerImpl, ServerConfigurationPacketListenerImpl). A
//! player that completes configuration continues in the play state on the
//! network threads ([`io_pool`]): they forward decoded packets to the game
//! thread, frame, compress and encrypt what the game queues, and keep the
//! keep-alive schedule on their own so a long tick never times a client out.
mod cauldron_wire;
mod components;
mod configure;
mod handshake_flow;
mod login_flow;
#[cfg(test)]
mod payload_order_tests;
mod payloads;
mod play_loop;
mod sender;
mod shared_frames;
mod watch;

use components::login_disconnect;
pub use components::{component_json, component_tag, component_value, valid_name};
#[cfg(test)]
pub(super) use configure::accept_code_of_conduct;
use configure::{
    PACK_DECLINED, configure, far_terrain_exceeded, pack_rejected, rate_exceeded,
    undrained_exceeded,
};
#[cfg(test)]
use configure::{UNEXPECTED_TASK, mod_mismatch, offer_pack, recv_within, vanilla_mod_list_summary};
pub(super) use handshake_flow::serve;
pub use handshake_flow::serve_local;
use handshake_flow::{
    lost, refuse, refuse_cookie_in_configuration, translatable_client, user_name,
};
#[cfg(test)]
use handshake_flow::{serve_connection, typed_address};
#[cfg(test)]
use login_flow::login_profile_properties;
pub(super) use login_flow::refused_on_accept;
use login_flow::{Parts, serve_login};
#[cfg(test)]
use play_loop::{COMMAND_SUGGESTION, checked_play, counted_id};
use play_loop::{PacketRate, play};
pub use sender::flush_all;
use shared_frames::REMOTE_THRESHOLD;
#[cfg(test)]
use shared_frames::{SharedFrames, frame_body};
pub use shared_frames::{forget_shared_frames, shared_frame_census, sweep_shared_frames};
pub(super) use shared_frames::{frame_body_tallied, precompress};
use watch::ConfigurationWatch;
#[cfg(test)]
use watch::WatchState;

use super::config_payloads::{
    ConfigIo, LockedConfigSink, negotiation_disconnect, payload_disconnect, receive_configuration,
    send_payload_control,
};
use super::{
    Body, Joined, NetEvent, OneOrMany, Out, Shared, chunk_cache,
    data::{CORE_PACK, SyncData},
    forwarding,
    io_pool::{self, Session as _},
};
use crate::raw_payloads::{Side, Transport};
use crate::text::Text;
use horizon_protocol::{
    PROTOCOL_VERSION,
    connection::{ConnWriter, Connection, Counters},
    crypto::{OPTION_COMPRESSION, offline_uuid, uuid_string},
    packets::{
        Empty,
        configuration::{self as cfg, ClientInformation, KnownPack},
        handshake, login, play, status,
    },
    payload_negotiation::Phase,
    text::translatable,
};
use mod_api::{PayloadFrameStage, PayloadId, PayloadSendError};
pub use payloads::{PreparedBundle, PreparedPayload};
use std::{
    cell::Cell,
    net::TcpStream,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicUsize, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

/// ServerCommonPacketListenerImpl.keepConnectionAlive: a keep-alive every 15 s,
/// and a client that has not answered the last one by the next is dropped.
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(15);
/// ReadTimeoutHandler(30) in ServerConnectionListener: a connection that sends
/// nothing for 30 s.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the handshake, a status request and the login may wait for the client's next packet,
/// where vanilla waits 30 s: a client answers these at once, and each connection holds a thread
/// and one of the places the server keeps for connections, which a crowd of silent or slow
/// sockets would otherwise take for 30 s each. Configuration and play keep [`READ_TIMEOUT`] (a
/// resource pack downloads in configuration).
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the configuration steps a client completes by itself (answering the known packs,
/// the content check, finishing) may wait on it in all. Vanilla has no such limit, but its
/// players in configuration hold no place in the player list; here an admitted login holds one
/// from `try_admit` on, and each packet renews [`READ_TIMEOUT`], so a client that only answered
/// pings or sent stray packets would hold it for good. The steps that wait on the player (the
/// code of conduct, the resource pack prompt) and the server's own work don't count.
const CONFIGURATION_LIMIT: Duration = Duration::from_secs(120);
/// How long each prompt the player answers in configuration (the code of conduct, the resource
/// pack: its download can take minutes) may wait on them. Vanilla has no limit, but here an
/// admitted login holds a player's place from `try_admit` on; this bounds a client that never
/// answers.
const PROMPT_LIMIT: Duration = Duration::from_secs(300);
/// How long a resource pack may take to download and load once the client reports progress
/// (accepted, downloaded), in all from that first report: [`PROMPT_LIMIT`] bounds only the
/// player's answer. A large pack on a slow line can take minutes; this still ends a client that
/// never finishes.
const PACK_LOAD_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Configuration's limits ([`CONFIGURATION_LIMIT`], [`PROMPT_LIMIT`], [`PACK_LOAD_LIMIT`]): a
/// test shortens them.
#[derive(Clone, Copy, Debug)]
pub(super) struct ConfigurationLimits {
    pub(super) automatic: Duration,
    pub(super) prompt: Duration,
    pub(super) pack_load: Duration,
}

/// The keep-alive clock of a play connection, shared by its network thread
/// (which sends the keep-alives) and the game thread (which watches them).
struct KeepAliveWatch {
    /// What keep-alive ids count from: an id is its sending time in ms.
    start: Instant,
    /// The id of the last keep-alive the client answered (-1: none yet).
    alive: Arc<AtomicI64>,
}

thread_local! {
    static HOLDING: Cell<bool> = const { Cell::new(false) };
}

/// While one is alive, the packets this thread sends to each player are held
/// and handed to the player's network thread together by
/// [`PlayerSender::flush`] or [`flush_all`]: one hand-over per player per tick
/// rather than one per packet. The bytes and their order don't change.
pub struct Holding(bool);
impl Holding {
    pub fn start() -> Self {
        Self(HOLDING.replace(true))
    }
}
impl Drop for Holding {
    fn drop(&mut self) {
        HOLDING.set(self.0);
    }
}

/// The packets (and their bytes) a connection's network thread has handed the hub and the hub hasn't
/// taken from its channel yet. The hub's inbox caps apply only as it drains that channel, at the start
/// of a tick: while a tick runs long (an autosave, chunk generation) a client could otherwise queue
/// tiny packets without bound, each a boxed `Serverbound` many times its size on the wire.
#[derive(Debug, Default)]
pub struct Undrained {
    packets: AtomicUsize,
    bytes: AtomicUsize,
}
impl Undrained {
    /// Twice the hub's inbox caps: a client within them never comes near.
    pub const MAX_PACKETS: usize = 2 * super::hub::INBOX_LIMIT;
    pub const MAX_BYTES: usize = 2 * super::hub::INBOX_BYTES;
    /// Count a packet of `bytes` handed to the hub, or `false` (counting nothing) when that would
    /// pass a cap: the network thread disconnects the client then.
    pub fn handed(&self, bytes: usize) -> bool {
        let packets = self.packets.fetch_add(1, Ordering::AcqRel);
        let total = self.bytes.fetch_add(bytes, Ordering::AcqRel);
        if packets >= Self::MAX_PACKETS || total.saturating_add(bytes) > Self::MAX_BYTES {
            self.taken(bytes);
            return false;
        }
        true
    }
    /// The hub took a packet of `bytes` from its channel.
    pub fn taken(&self, bytes: usize) {
        self.packets.fetch_sub(1, Ordering::AcqRel);
        self.bytes.fetch_sub(bytes, Ordering::AcqRel);
    }
}

/// What the mods ruled on a packet staged for them (`server_packet`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ruling {
    /// Send it as it is.
    Keep,
    /// Drop it: the client never gets it.
    Cancel,
    /// Send these bytes (the packet id as a leading varint, then the body) in its place.
    Replace(Vec<u8>),
}

/// Shared by sender clones to keep deferred payloads within their journal budget.
#[derive(Default)]
struct ConnectionInfo {
    client_build: Option<String>,
    /// The older release of a client the proxy in front translates for ([`forwarding`]). This connection
    /// speaks the pinned one: translating here too would garble its packets.
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
    far: std::sync::OnceLock<std::sync::Weak<crate::lod_net::Seat>>,
    /// The players it holds a tab list entry for, as the packets it was sent left it.
    tab: Mutex<Tab>,
    /// Changes with each change of `tab`'s `listed`.
    tab_version: std::sync::atomic::AtomicU64,
    /// Its player left the server: no hub may list it again.
    left: AtomicBool,
}
#[derive(Default)]
struct Tab {
    listed: crate::fast_hash::FxHashSet<u128>,
    /// Existing entries with a viewer-only name. Only the viewer's client keeps the text.
    private_names: crate::fast_hash::FxHashSet<u128>,
    /// What the packets out for a mod's ruling ([`PlayerSender::take_staged`]) would change.
    ruling: Vec<TabChange>,
}
/// What a packet does to a client's tab list.
#[derive(Clone, Copy)]
enum TabChange {
    Add(u128),
    Remove(u128),
    /// The client goes back to configuration.
    Clear,
}
impl TabChange {
    /// Whether that changed `listed`.
    fn apply(self, listed: &mut crate::fast_hash::FxHashSet<u128>) -> bool {
        match self {
            Self::Add(uuid) => listed.insert(uuid),
            Self::Remove(uuid) => listed.remove(&uuid),
            Self::Clear => !std::mem::take(listed).is_empty(),
        }
    }
}
/// A client's tab list as [`PlayerSender::tab_list`] finds it.
pub(crate) struct TabList {
    /// The entries it was sent.
    pub now: crate::fast_hash::FxHashSet<u128>,
    /// The entries it has once the packets waiting for the tick or a mod's ruling are sent.
    pub then: crate::fast_hash::FxHashSet<u128>,
    /// [`PlayerSender::tab_version`] of `now`.
    pub version: u64,
}

/// The sending half given to the game thread.
#[derive(Clone)]
pub struct PlayerSender {
    payload_transport: Arc<Transport>,
    /// This guest has not matched the content registry that declares this optional type.
    hidden_cauldron_kind: Option<i32>,
    /// What the player's network thread has handed the hub and the hub hasn't taken yet.
    pub undrained: Arc<Undrained>,
    /// The bytes of the bodies sent and not framed yet.
    pub pending: Arc<AtomicUsize>,
    held: Arc<Mutex<Vec<Body>>>,
    /// A packet of an id a mod watches ([`super::outgoing_watch`]) was sent: it and what follows stay
    /// in `held` until [`Self::release_ruled`], which the game calls once a tick and which ends it.
    /// Off, a send reads one relaxed atomic more than before.
    staging: Arc<AtomicBool>,
    /// Prepared payloads (a mod's plugin messages) published while staging: each waits with the
    /// position it was sent at in the staged order, and goes out in that place when
    /// [`Self::release_ruled`] hands the packets over, so it neither overtakes a held packet nor
    /// hands over packets nobody ruled on.
    late: Arc<Mutex<Vec<LatePayload>>>,
    /// How many packets [`Self::take_staged`] took for the ruling now running (0 outside one).
    taken: Arc<std::sync::atomic::AtomicUsize>,
    framing: horizon_protocol::connection::Framing,
    to: To,
    /// The connection's bytes on the wire (after compression and encryption), counted by its
    /// network thread: `horizon-report`'s network use per player. None for a test's channel.
    wire: Option<Arc<Counters>>,
    /// Registry negotiation belongs to this live connection, never a process-wide UUID cache.
    pub datapack_offer: Option<Arc<[u8]>>,
    pub(crate) data_map_generation: Arc<std::sync::atomic::AtomicU64>,
    /// The plugin channels the client announced, in configuration and play.
    pub announced: Arc<super::announced_channels::AnnouncedChannels>,
    /// Its `horizon:levels` answer: its revision and the levels besides its own it can view.
    pub viewed_levels: horizon_protocol::viewed_levels::Answer,
    /// The `horizon:menu_extra` payload layout the client reads: its revision answer,
    /// 0 for one that did not answer (the legacy layout, a menu of a block only).
    pub menu_extra_rev: u8,
    /// The chunks its client keeps (`chunk_ref`); none when it is sent every chunk in full.
    pub chunk_holds: Option<Arc<super::chunk_ref::Holds>>,
    /// The play packets sent and received, by id, while a mod counts them; shared with the
    /// connection's network thread, which counts what it receives.
    pub packet_counts: Arc<super::packet_counts::PacketCounts>,
    /// The host and port the client typed in its handshake ([`typed_address`]), None for a
    /// connection that sent none.
    pub connect: Option<(Arc<str>, u16)>,
    /// The older release this connection is translated for, `None` for the pinned one and behind a proxy
    /// that translates (`Connection::older_client`). What the client itself is on: [`Self::client_release`].
    pub older_client: Option<horizon_protocol::adapter::ServerVersion>,
    info: Arc<ConnectionInfo>,
}
#[derive(Clone)]
enum To {
    /// A connectionless actor: nothing is ever delivered.
    Disabled,
    /// A server-side virtual operator: bounded in-memory capture, no TCP socket.
    Virtual(Arc<super::virtual_op::CaptureSink>),
    /// A test's channel.
    Channel(Sender<Out>),
    /// A connection on the network threads, and its keep-alive clock.
    Pool(Arc<io_pool::Outbox>, Arc<KeepAliveWatch>),
}

/// A prepared payload or bundle waiting for a ruling to end: its framed bytes, their charge and `at`, where
/// it sits in the staged order. `at` counts the packets `take_staged` has taken plus the bodies
/// still held; taking those bodies remaps the held part to packets (see there).
struct LatePayload {
    at: usize,
    body: LatePayloadBody,
}
enum LatePayloadBody {
    Single(Vec<u8>, usize),
    Bundle(Vec<(Vec<u8>, usize)>),
}

/// How long one write may wait on a peer that reads nothing: as long as a read may wait.
const WRITE_TIMEOUT: Duration = READ_TIMEOUT;

/// The address a memory connection logs in from: no network peer has port 0.
pub const MEMORY_ADDRESS: std::net::SocketAddr = std::net::SocketAddr::V4(
    std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 0),
);

/// A player's game profile at login, before the server sends it (`player_login_profile`): the
/// UUID and name the login authenticated and the properties it would send. The mods may change
/// the properties; a list past the profile limits leaves the login's own. Runs on the connection
/// thread, so the callback it reaches has no host.
#[inline(never)]
pub fn native_player_login_profile(
    player: u128,
    name: &str,
    properties: &mut Vec<mod_api::ProfileProperty>,
) {
    crate::native_client_hooks::player_login_profile(player, name, properties);
}

/// A socket the listener accepted, before anything is read from it (`connection_accepted`).
/// Runs on the listener's thread, so the callback it reaches has no host.
#[inline(never)]
pub fn native_connection_accepted(address: &str, cancel: &mut bool) {
    crate::native_client_hooks::connection_accepted(address, cancel);
}

/// A client's Login Start (`player_login_start`), before encryption and the Mojang lookup. Runs
/// on the connection thread, so the callback it reaches has no host.
#[inline(never)]
pub fn native_player_login_start(
    address: &str,
    name: &str,
    protocol: i32,
    host: &str,
    cancel: &mut bool,
    reason: &mut Option<Text>,
) {
    crate::native_client_hooks::player_login_start(address, name, protocol, host, cancel, reason);
}

/// A player's play state on its network thread.
struct PlayConn {
    payload_sender: PlayerSender,
    payload_transport: Arc<Transport>,
    conn: u32,
    shared: Arc<Shared>,
    uuid: u128,
    name: String,
    required_pack: bool,
    rate: Option<PacketRate>,
    watch: Arc<KeepAliveWatch>,
    /// Smoothed keep-alive round trip in milliseconds.
    latency: Arc<AtomicI32>,
    /// The keep-alive waiting for its answer, and when it was sent.
    sent_at: Option<(i64, Instant)>,
    next_keep_alive: Instant,
    /// The connection's place among the server's, given back once closed.
    counted: Option<super::Counted>,
    /// Shared with the player's [`PlayerSender`]: what the hub hasn't taken yet.
    undrained: Arc<Undrained>,
    /// Shared with the player's [`PlayerSender`]: the packets counted while a mod asks.
    packet_counts: Arc<super::packet_counts::PacketCounts>,
    /// Already-decoded play event awaiting ingress budget after `Refusal::Pressure`.
    deferred: Option<NetEvent>,
    /// Export fences not echoed yet: packets received before them wait behind a mod's payload.
    fences: Vec<Vec<u8>>,
    /// Its far terrain requests are answered on this thread, not by the tick.
    far: Option<Arc<crate::lod_net::Seat>>,
}

#[cfg(test)]
fn test_play_conn(lan: &crate::lan::Lan, conn: u32, uuid: u128, pending: Option<i64>) -> PlayConn {
    PlayConn {
        payload_sender: PlayerSender::disabled(),
        payload_transport: Transport::empty(),
        conn,
        shared: lan.shared.clone(),
        uuid,
        name: if uuid == 1 { "Owner" } else { "p" }.to_owned(),
        required_pack: false,
        rate: None,
        watch: Arc::new(KeepAliveWatch {
            start: Instant::now(),
            alive: Arc::new(AtomicI64::new(-1)),
        }),
        latency: Arc::new(AtomicI32::new(0)),
        sent_at: pending.map(|id| (id, Instant::now())),
        next_keep_alive: Instant::now(),
        counted: None,
        undrained: Arc::default(),
        packet_counts: Arc::default(),
        deferred: None,
        fences: Vec::new(),
        far: None,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod typed_address_tests {
    use super::*;
    fn typed(host: &str, port: u16, memory: bool) -> Option<(String, u16)> {
        let intention = handshake::Intention {
            protocol: 0,
            host: host.into(),
            port,
            intent: handshake::LOGIN,
        };
        typed_address(&intention, memory).map(|(host, port)| (host.to_string(), port))
    }
    /// The host and port as typed, the host cut where a proxy puts its own data.
    #[test]
    fn the_host_is_the_text_before_a_nul() {
        let play = Some(("play.example.com".to_owned(), 25570));
        assert_eq!(typed("play.example.com", 25570, false), play);
        assert_eq!(
            typed("play.example.com\x00198.51.100.7\x00uuid", 25570, false),
            play
        );
        assert_eq!(typed("", 25565, false), None);
        assert_eq!(typed("\0data", 25565, false), None);
        assert_eq!(typed("localhost", 25565, true), None);
    }
}

#[cfg(test)]
mod outgoing_budget_tests;

#[cfg(test)]
#[path = "datapack_offer_tests.rs"]
mod datapack_offer_tests;

#[cfg(test)]
mod first_byte_tests {
    use super::*;

    /// Past the peek (a fallback), a timeout after some bytes is still no silent socket: the
    /// reader's byte count says so.
    #[test]
    #[ignore = "daily"]
    fn a_timeout_after_bytes_read_is_no_silent_socket() {
        use crate::lan::flood;
        use std::io::Write;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Bytes".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        client.write_all(&[0x10]).unwrap();
        let c = Connection::from_stream(server).unwrap();
        let result = serve_connection(c, peer, lan.shared.clone(), None);
        assert_eq!(flood::outcome(&result), flood::Outcome::LoginTimeout);
    }
}

#[cfg(test)]
mod handshake_hook_tests;

#[cfg(test)]
mod counted_id_tests {
    use super::counted_id;

    #[test]
    fn unknown_inbound_ids_share_one_counter() {
        let last = horizon_protocol::ids::play::serverbound::NAMES.len() as i32 - 1;
        assert_eq!(counted_id(0), 0);
        assert_eq!(counted_id(last), last);
        for unknown in [last + 1, 1_000_000, i32::MAX, -5] {
            assert_eq!(counted_id(unknown), -1, "{unknown}");
        }
    }
}
