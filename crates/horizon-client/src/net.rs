//! Multiplayer session: a network thread that connects to a server, logs in,
//! runs the configuration phase and then forwards decoded play packets to the
//! game thread. Keep-alives are answered on the network thread; pings wait for
//! the game thread, like ClientCommonPacketListenerImpl.handlePing, so a pong
//! cannot overtake an earlier world update or teleport acknowledgement.
//! Online-mode servers need the Microsoft account the launcher signed in
//! (crate::auth): the login joins the server through the session service and
//! encrypts the connection (ClientHandshakePacketListenerImpl.handleHello).
use crate::auth::AuthSession;
pub mod early_login;
pub mod ingress;
mod known_packs;
pub use known_packs::with_own_entry;
use known_packs::{fill_known_entries, select_known_packs, type_attribute_values};
mod early_join;
#[cfg(test)]
#[path = "net/mod_packet_tests.rs"]
mod mod_packet_tests;
pub(crate) mod queued_writer;
mod server_version;
use horizon_protocol::{
    PROTOCOL_VERSION,
    connection::{ConnReader, Connection, Counters},
    crypto::{
        KeyExchange, OPTION_ENCRYPTION, Peer, SessionInfo, SessionKeys, generate_secret,
        offline_uuid, public_key_from_der, server_hash,
    },
    packets::{Empty, configuration as cfg, handshake, login, play},
    registry::Dynamic,
    rsa::RsaPublicKey,
    servers::parse_address_with_query,
    text::{Language, plain, translatable},
};
use queued_writer::QueuedWriter;
pub use queued_writer::{PreparedPacket, PreparedPayload};
#[cfg(test)]
use std::sync::mpsc::channel;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use {
    horizon_core::nbt::{JavaString, Tag},
    horizon_world::item_defaults::ItemData,
};

use horizon_hooks::tunnel;

/// `CommonListenerCookie.serverCookies`: cookies the server asked the client
/// to store (`ClientboundStoreCookiePacket`), answered to
/// `ClientboundCookieRequestPacket`. A `transfer` carries them to the next
/// connection (`TransferState`), so a proxy's backend switch keeps them.
pub type Cookies = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// The most distinct cookie keys one client keeps, across transfers. A proxy
/// stores a handful (a session, forwarding data); 256 is generous headroom
/// and bounds a server minting a fresh key per packet.
pub const MAX_COOKIES: usize = 256;
/// The most charged bytes of kept cookies (keys plus payloads). One payload
/// is already capped at 5120 bytes by the codec; 1 MiB of cookies is ~200
/// maximum-size payloads, far beyond any proxy's session data.
pub const MAX_COOKIE_BYTES: usize = 1024 * 1024;

/// Stores one cookie, refusing past [`MAX_COOKIES`] distinct keys or
/// [`MAX_COOKIE_BYTES`] charged bytes (key plus payload). Replacing a key
/// with a smaller payload always fits. A refusal changes nothing; the
/// network thread ends the connection on it.
fn store_cookie(cookies: &Cookies, key: String, payload: Vec<u8>) -> Result<(), String> {
    let mut cookies = cookies.lock().unwrap();
    let new_charge = key.len().saturating_add(payload.len());
    let replaced = cookies
        .get(&key)
        .map_or(0, |old| key.len().saturating_add(old.len()));
    let total = cookies
        .iter()
        .map(|(k, v)| k.len().saturating_add(v.len()))
        .fold(0usize, usize::saturating_add)
        .saturating_sub(replaced)
        .saturating_add(new_charge);
    if !cookies.contains_key(&key) && cookies.len() >= MAX_COOKIES {
        return Err(format!(
            "server stored more than {MAX_COOKIES} distinct cookies"
        ));
    }
    if total > MAX_COOKIE_BYTES {
        return Err(format!(
            "server stored more than {MAX_COOKIE_BYTES} bytes of cookies"
        ));
    }
    cookies.insert(key, payload);
    Ok(())
}

/// A recording of the session's packets: the tap a replay recorder plugs into. Replay recording is a
/// platform feature (docs/layers.md, "Controllers, splitscreen, replays and UI pages"); the engine only
/// hands it the packets: the network thread what it receives, the game thread what the client makes for
/// the recording itself (its own movement, pose and swings).
pub trait PacketRecorder: Send {
    /// Whether it still takes packets (false once stopped or failed).
    fn is_active(&self) -> bool;
    /// A play packet the network thread received, decoded, with its id and payload as they came.
    /// The recorder decides what it keeps.
    fn received(&self, packet: &play::Clientbound, id: i32, payload: &[u8]);
    /// A packet the client made for the recording, encoded, stamped now.
    fn record_packet(&self, id: i32, payload: &[u8]);
    fn status(&self) -> RecorderStatus;
    /// Finishes the recording; the file it wrote.
    fn stop(self: Box<Self>) -> std::io::Result<PathBuf>;
}

/// Where a recording stands.
#[derive(Clone, Debug, PartialEq)]
pub struct RecorderStatus {
    pub active: bool,
    pub path: PathBuf,
    pub elapsed: Duration,
    pub packet_count: u64,
    pub bytes_written: u64,
    pub error: Option<String>,
}

/// The session's recorder, shared with its network thread.
type RecorderSlot = Arc<Mutex<Option<Box<dyn PacketRecorder>>>>;

/// Private play marker on the integrated owner's memory connection. It orders
/// export ticks with the ordinary packet queues without entering replays or mod hooks.
#[doc(hidden)]
pub const EXPORT_FENCE: i32 = -1;

/// What the network thread reports to the game.
pub enum Event {
    /// Progress text for the connecting screen.
    Status(String),
    /// The server's `minecraft:brand` custom payload.
    Brand(String),
    /// The server runs mods' quiet commands (`horizon_protocol::quiet`).
    QuietCommands,
    /// The server supports private custom recipe-book synchronization.
    CustomBooks,
    /// The server samples far terrain for this client (`lod_net`).
    FarTerrain(crate::lod_net::Offer),
    /// ClientConfigurationPacketListenerImpl.handleEnabledFeatures.
    Features(Vec<String>),
    /// Complete configuration snapshot for this connection, applied at Login.
    DataMaps(Vec<u8>),
    /// Configuration finished: the play state begins with these registries.
    Joined {
        registries: Arc<Dynamic>,
        uuid: u128,
        name: String,
    },
    Packet(Box<play::Clientbound>),
    /// Registered application bytes, owned until the receiving root transaction ends.
    RawPayload(Box<crate::raw_payloads::Incoming>),
    /// A packet that failed to decode (skipped, like vanilla's skippable packets).
    DecodeError(String),
    /// The server sent us back to configuration (`ClientboundStartConfigurationPacket`):
    /// the game shows `ServerReconfigScreen` until the server logs it in again.
    Reconfiguring,
    /// Discard the chat saved when leaving Play.
    ResetChat,
    /// The server sent us back to configuration and finished it again.
    Reconfigured(u64, Arc<Dynamic>),
    /// ClientboundResourcePackPushPacket, in configuration or in play.
    PackPush(cfg::ResourcePackPush),
    /// ClientboundResourcePackPopPacket: one pack, or every pack.
    PackPop(Option<u128>),
    /// `show_dialog` in configuration: the dialog itself.
    ShowDialog(horizon_core::nbt::Tag),
    /// `clear_dialog` in configuration.
    ClearDialog,
    /// ClientboundCodeOfConductPacket: the game shows it and answers with
    /// `Session::accept_code_of_conduct` or a disconnect; until then the
    /// server waits in configuration.
    CodeOfConduct(String),
    /// `ClientboundTransferPacket`: the server sent us to another address.
    /// The connection ends right after; the game reconnects there with the
    /// stored cookies.
    Transfer {
        host: String,
        port: i32,
    },
    /// `ClientboundServerLinksPacket`: the links the pause menu's "Server
    /// Links..." lists (ClientCommonPacketListenerImpl.handleServerLinks).
    ServerLinks(Vec<cfg::ServerLink>),
    /// The connection ended. `from_server`: the server gave the reason (or
    /// the connection was refused for good), rather than the connection
    /// failing (auto-reconnect retries only failures and shutdowns).
    Disconnected {
        reason: String,
        /// The reason's translation key, when it had one
        /// (`reconnect::allowed` classifies by it).
        key: Option<String>,
        /// The server's component as JSON ([`Reason::component`]), for the screen to draw
        /// styled; None for a reason of the client's own.
        component: Option<String>,
        from_server: bool,
        /// The exception that ended it ([`Reason::exception`]): the game writes a disconnect
        /// report and offers it on the screen.
        exception: Option<String>,
    },
    /// A closed server bundle. These travel as one channel item so
    /// `Session::poll` never hands the game a prefix, and the receiving loop
    /// applies every contained event before it can process anything after it.
    Bundle(Box<[Event]>),
}

/// The play ingress byte budget. Bundle staging (raw payloads and decoded
/// packets between delimiters) is charged against what is still free here
/// before it is accepted, so staging cannot grow past the connection budget.
const INGRESS_BUDGET: usize = horizon_protocol::buf::MAX_PACKET_HEAP;

fn event_channel() -> (ingress::Producer<Event>, ingress::Consumer<Event>) {
    event_channel_with_capacity(INGRESS_BUDGET)
}
fn event_channel_with_capacity(
    capacity: usize,
) -> (ingress::Producer<Event>, ingress::Consumer<Event>) {
    ingress::channel(capacity, Event::ingress_charge).expect("positive incoming byte budget")
}
impl Event {
    fn ingress_charge(&self) -> usize {
        use horizon_protocol::retained::OwnedHeap;
        use std::mem::{align_of, size_of};
        let dynamic = |value: &Dynamic| {
            size_of::<Dynamic>() + 2 * size_of::<usize>() + align_of::<Dynamic>() - 1
                + value.fresh_owned_heap_bytes()
        };
        let owned = match self {
            Self::Status(s) | Self::Brand(s) | Self::DecodeError(s) | Self::CodeOfConduct(s) => {
                s.capacity()
            }
            Self::QuietCommands
            | Self::CustomBooks
            | Self::Reconfiguring
            | Self::ResetChat
            | Self::ClearDialog
            | Self::PackPop(_) => 0,
            Self::FarTerrain(crate::lod_net::Offer {
                distance: _,
                in_flight: _,
                per_second: _,
            }) => 0,
            Self::Features(values) => values.owned_heap_bytes(),
            Self::DataMaps(bytes) => bytes.capacity(),
            // configure only inserts/replaces before freezing these snapshots.
            Self::Joined {
                registries,
                uuid: _,
                name,
            } => dynamic(registries).saturating_add(name.capacity()),
            Self::Reconfigured(_, registries) => dynamic(registries),
            Self::Packet(packet) => {
                size_of::<play::Clientbound>().saturating_add(packet.as_ref().owned_heap_bytes())
            }
            Self::RawPayload(incoming) => size_of::<crate::raw_payloads::Incoming>()
                .saturating_add(incoming.owned_heap_bytes()),
            Self::PackPush(packet) => packet.owned_heap_bytes(),
            Self::ShowDialog(tag) => tag.owned_heap_bytes(),
            Self::Transfer { host, port: _ } => host.capacity(),
            Self::ServerLinks(links) => links.owned_heap_bytes(),
            Self::Disconnected {
                reason,
                key,
                component,
                from_server: _,
                exception,
            } => reason
                .capacity()
                .saturating_add(key.owned_heap_bytes())
                .saturating_add(component.owned_heap_bytes())
                .saturating_add(exception.owned_heap_bytes()),
            Self::Bundle(events) => {
                let mut bytes = events.len().saturating_mul(size_of::<Self>());
                for event in events.iter() {
                    bytes = bytes.saturating_add(event.ingress_charge());
                }
                bytes
            }
        };
        // Layout-derived allowance for a frozen receiving vector, actor backlog,
        // decoder marker and retained receipt, including vector spare capacity.
        // Raw application buffers themselves are never multiplied.
        owned.saturating_add(8 * size_of::<(Self, ingress::ReceiveLease<Self>, usize, usize)>())
    }
}

/// The connection's traffic counters, once it is open.
type SharedCounters = Mutex<Option<Arc<Counters>>>;

pub struct Session {
    events: ingress::Consumer<Event>,
    payload_events: ingress::Producer<Event>,
    payloads: Arc<crate::raw_payloads::Transport>,
    writer: Arc<Mutex<Option<QueuedWriter>>>,
    /// The connection is in configuration (else in play). Changed only
    /// with `writer` locked, as the packet that switches is sent.
    configuring: Arc<AtomicBool>,
    /// Monotonic play epoch incremented on `StartConfiguration`.
    play_epoch: Arc<AtomicU64>,
    /// Play epoch last acknowledged by the game thread via `Event::Reconfigured`.
    client_play_epoch: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
    pub address: String,
    pub name: String,
    pub counters: Arc<Mutex<Option<Arc<Counters>>>>,
    /// The cookies this server stored on us (`ClientboundStoreCookiePacket`).
    pub cookies: Cookies,
    /// HORIZON_NET_DEBUG=1 logs every packet sent from the game thread.
    debug: bool,
    /// The far terrain requests waiting for the server (`lod_net`).
    far: Arc<crate::lod_net::Inbox>,
    /// The recording running, if any.
    recorder: RecorderSlot,
    /// This connection's number, new for each one ([`Session::serial`]).
    serial: u64,
    /// How far the connection got ([`Reached`]), set by its network thread.
    reached: Arc<AtomicU8>,
    /// Set by [`Session::disconnect`]: the network thread polls it while it
    /// waits out a session-service rate limit, so Cancelling the connecting
    /// screen ends that wait instead of leaving a sleeping thread that
    /// would reconnect behind the player's back.
    cancelled: Arc<AtomicBool>,
}

/// How far a connection got before it ended; the disconnect screen's title says which
/// listener saw the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reached {
    /// Resolving the address or opening the socket: `ConnectScreen`'s connect thread.
    Connecting,
    /// The socket is open and the login has not finished: `ClientHandshakePacketListenerImpl`.
    Login,
    /// `ClientboundLoginFinishedPacket` came: the configuration and play listeners
    /// (`ClientCommonPacketListenerImpl`).
    LoggedIn,
}
impl Reached {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Connecting,
            1 => Self::Login,
            _ => Self::LoggedIn,
        }
    }
}
/// The next [`Session::serial`].
static NEXT_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn next_serial() -> u64 {
    NEXT_SERIAL.fetch_add(1, Ordering::Relaxed)
}
use std::path::PathBuf;

impl Session {
    /// A number of its own for each connection, never 0: entity ids are per connection, so what
    /// is kept by id goes when it changes (`horizon_hooks::players::PlayerModels::connection`).
    pub fn serial(&self) -> u64 {
        self.serial
    }
    /// How far the connection got: read after its `Event::Disconnected`, it says where it ended.
    pub fn reached(&self) -> Reached {
        Reached::from_u8(self.reached.load(Ordering::Acquire))
    }
    /// The negotiated wire release, once the connection has been established.
    pub fn server_version(&self) -> horizon_protocol::adapter::ServerVersion {
        self.writer.lock().unwrap().as_ref().map_or(
            horizon_protocol::adapter::ServerVersion::Current,
            QueuedWriter::server_version,
        )
    }

    /// The hashed seed an older server zooms its biomes with (its last login or respawn); `None` on the
    /// pinned release, whose chunks hold a biome per block.
    pub fn biome_seed(&self) -> Option<i64> {
        self.writer
            .lock()
            .unwrap()
            .as_ref()
            .and_then(QueuedWriter::biome_seed)
    }

    /// Secure-chat enforcement synchronized later than login on older servers.
    pub fn legacy_secure_chat_enforcement(&self) -> Option<bool> {
        self.writer
            .lock()
            .unwrap()
            .as_ref()
            .and_then(QueuedWriter::legacy_secure_chat_enforcement)
    }

    /// Start connecting in the background, as `auth`'s account when there is one.
    pub fn connect(
        address: &str,
        name: &str,
        auth: Option<Arc<AuthSession>>,
        info: cfg::ClientInformation,
        lang: Arc<Language>,
        resources: Arc<ItemData>,
    ) -> Self {
        Self::start(
            address, name, auth, info, lang, None, None, resources, false,
        )
    }
    /// `ClientHandshakePacketListenerImpl.handleHello`: LAN entries can continue
    /// after session authentication fails; the server still decides whether to admit them.
    /// Only for entries selected from LAN discovery, not addresses classified by IP.
    pub fn connect_lan(
        address: &str,
        name: &str,
        auth: Option<Arc<AuthSession>>,
        info: cfg::ClientInformation,
        lang: Arc<Language>,
        resources: Arc<ItemData>,
    ) -> Self {
        Self::start(address, name, auth, info, lang, None, None, resources, true)
    }
    /// `ConnectScreen.startConnecting` for a `transfer`: the cookies the
    /// server stored carry to the new connection (`TransferState`).
    pub fn connect_transferred(
        address: &str,
        name: &str,
        auth: Option<Arc<AuthSession>>,
        info: cfg::ClientInformation,
        lang: Arc<Language>,
        cookies: Cookies,
        resources: Arc<ItemData>,
    ) -> Self {
        Self::start(
            address,
            name,
            auth,
            info,
            lang,
            None,
            Some(cookies),
            resources,
            false,
        )
    }
    /// Join an integrated server through memory (`Connection.connectToLocalServer`). The
    /// hello still names the signed-in account (`Minecraft.handleClientLogin`'s
    /// `ServerboundHelloPacket(getUser().getName(), getUser().getProfileId())`), so the
    /// world's `players/data/<uuid>.dat` and `singleplayer_uuid` are the account's.
    pub fn connect_local(
        pipe: horizon_protocol::connection::Pipe,
        name: &str,
        auth: Option<Arc<AuthSession>>,
        info: cfg::ClientInformation,
        lang: Arc<Language>,
        resources: Arc<ItemData>,
    ) -> Self {
        Self::start(
            "local",
            name,
            auth,
            info,
            lang,
            Some(pipe),
            None,
            resources,
            false,
        )
    }
    /// A lightweight session for studio replay playback without background network IO.
    pub fn replay(name: &str) -> Self {
        let (_send, events) = event_channel();
        Self {
            payload_events: _send,
            events,
            writer: Arc::new(Mutex::new(None)),
            configuring: Arc::new(AtomicBool::new(false)),
            play_epoch: Arc::new(AtomicU64::new(0)),
            client_play_epoch: Arc::new(AtomicU64::new(0)),
            thread: None,
            payloads: crate::raw_payloads::Transport::empty(),
            address: "studio-replay".to_owned(),
            name: name.to_owned(),
            counters: Arc::new(Mutex::new(None)),
            cookies: Default::default(),
            debug: false,
            far: Arc::new(crate::lod_net::Inbox::default()),
            recorder: Arc::new(Mutex::new(None)),
            serial: next_serial(),
            // A recording plays from its world: what ends it ends a world, not a login.
            reached: Arc::new(AtomicU8::new(Reached::LoggedIn as u8)),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    fn start(
        address: &str,
        name: &str,
        auth: Option<Arc<AuthSession>>,
        info: cfg::ClientInformation,
        lang: Arc<Language>,
        local: Option<horizon_protocol::connection::Pipe>,
        cookies: Option<Cookies>,
        resources: Arc<ItemData>,
        lan: bool,
    ) -> Self {
        let (send, events) = event_channel();
        let payload_events = send.clone();
        let captured_payloads =
            crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client);
        let payloads = captured_payloads
            .as_ref()
            .cloned()
            .unwrap_or_else(|_| crate::raw_payloads::Transport::empty());
        let thread_payloads = payloads.clone();
        let writer: Arc<Mutex<Option<QueuedWriter>>> = Arc::new(Mutex::new(None));
        let configuring = Arc::new(AtomicBool::new(true));
        let play_epoch = Arc::new(AtomicU64::new(0));
        let client_play_epoch = Arc::new(AtomicU64::new(0));
        let counters = Arc::new(Mutex::new(None));
        // Connection.initiateServerboundPlayConnection: a transfer's
        // handshake says so (ClientIntent.TRANSFER).
        let transferred = cookies.is_some();
        let cookies = cookies.unwrap_or_default();
        let (thread_writer, thread_counters, thread_cookies) =
            (writer.clone(), counters.clone(), cookies.clone());
        let thread_configuring = configuring.clone();
        let thread_play_epoch = play_epoch.clone();
        let far = Arc::new(crate::lod_net::Inbox::default());
        // The samplers' requests go out from their own threads, as `Session::send` does.
        far.attach({
            let (writer, configuring, play_epoch, client_play_epoch) = (
                writer.clone(),
                configuring.clone(),
                play_epoch.clone(),
                client_play_epoch.clone(),
            );
            Arc::new(
                move |data: &[u8], inbox: &crate::lod_net::Inbox, epoch: u64| {
                    use crate::lod_net::SinkOutcome;
                    let packet = play::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::lod_net::CHANNEL.into(),
                        data: data.to_vec(),
                    });
                    let Ok(body) = packet.try_encode() else {
                        // Not sent: the game thread's `send` refuses it (with a
                        // log) rather than the request vanishing here.
                        return SinkOutcome::Declined;
                    };
                    // Sent only inside `send_if_current`, under the writer lock:
                    // a cancellation (or reset) that completes before this point
                    // bumps the inbox epoch first, so the stale request is
                    // declined here and never reaches the (new) server.
                    inbox.send_if_current(epoch, || {
                        let mut writer = writer.lock().unwrap();
                        // Not while the server has the connection back in configuration (a proxy's
                        // next server): the game thread's `send_far_terrain` finds it there.
                        // Configuration ends (and this clears) before the game thread
                        // necessarily handles `Reconfiguring` and resets the inbox, so
                        // also require, as `Session::send` does, that the game has
                        // acknowledged the current play epoch: an old-world request
                        // must not reach the new server in that window.
                        if configuring.load(Ordering::Relaxed)
                            || client_play_epoch.load(Ordering::Acquire)
                                != play_epoch.load(Ordering::Acquire)
                        {
                            return SinkOutcome::Declined;
                        }
                        match writer.as_mut() {
                            Some(w) => {
                                if w.send(&body).is_err() {
                                    // The writer queue full-closed the transport: this
                                    // request is gone, not sent. Report it gone so the
                                    // inbox releases its waiter instead of retrying on
                                    // the dead writer.
                                    w.shutdown();
                                    SinkOutcome::Gone
                                } else {
                                    SinkOutcome::Sent
                                }
                            }
                            None => SinkOutcome::Declined,
                        }
                    })
                },
            )
        });
        let thread_far = far.clone();
        let recorder = Arc::new(Mutex::new(None));
        let thread_recorder = recorder.clone();
        let reached = Arc::new(AtomicU8::new(Reached::Connecting as u8));
        let thread_reached = reached.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread_cancelled = cancelled.clone();
        let (address_owned, name_owned) = (address.to_owned(), name.to_owned());
        // Payload handlers of wasm mods run on this thread (the client's network root).
        let thread = horizon_guest_stack::spawn("horizon-net".into(), move || {
            horizon_threads::favour_current();
            let result = captured_payloads.map_err(Reason::plain).and_then(|_| {
                run(
                    local,
                    &address_owned,
                    &name_owned,
                    auth.as_deref(),
                    info,
                    &lang,
                    &send,
                    &thread_writer,
                    &thread_configuring,
                    &thread_play_epoch,
                    &thread_counters,
                    &thread_cookies,
                    &thread_far,
                    transferred,
                    &resources,
                    lan,
                    &thread_recorder,
                    &thread_payloads,
                    &thread_reached,
                    &thread_cancelled,
                )
            });
            // A disconnect or transfer right after a MAIN payload still runs its handler.
            thread_payloads.wait_main();
            thread_payloads.close();
            thread_far.cancel();
            let from_server = result.is_ok();
            let why = result.unwrap_or_else(|e| e);
            if let Some(w) = thread_writer.lock().unwrap().take() {
                w.shutdown();
            }
            publish_disconnect(&send, why, from_server);
        })
        .inspect_err(|error| {
            // No reader runs to report the end: say it here, or the session waits forever.
            publish_disconnect(
                &payload_events,
                Reason::plain(format!("network thread: {error}")),
                false,
            );
        })
        .ok();
        let debug = std::env::var_os("HORIZON_NET_DEBUG").is_some();
        Self {
            events,
            payload_events,
            payloads,
            writer,
            configuring,
            play_epoch,
            client_play_epoch,
            thread,
            address: address.to_owned(),
            name: name.to_owned(),
            counters,
            cookies,
            debug,
            far,
            recorder,
            serial: next_serial(),
            reached,
            cancelled,
        }
    }
    /// Validate an untrusted mod packet once, reserve its physical writer credit,
    /// and return an invisible root-publication record. This is not Session::send:
    /// registered/engine channels must use their authority-aware service API.
    pub fn prepare_mod_packet(
        &self,
        packet: mod_api::ServerboundPlayPacket,
    ) -> std::result::Result<PreparedPacket, mod_api::SendPacketError> {
        use horizon_protocol::{
            buf::{Codec, Ident, Reader, Writer},
            packets::custom_payload,
        };
        use mod_api::SendPacketError;
        let id = match packet.id.namespace() {
            "minecraft" => horizon_protocol::ids::play::serverbound::NAMES
                .iter()
                .position(|name| *name == packet.id.path()),
            _ => None,
        }
        .ok_or(SendPacketError::UnknownPacket { id: packet.id })? as i32;
        if id == horizon_protocol::ids::play::serverbound::CUSTOM_PAYLOAD {
            // Check ownership before copying a potentially large application body.
            // Ident is the same identifier boundary used by the packet codec.
            let mut reader = Reader::new(&packet.body);
            let channel = Ident::read(&mut reader).map_err(|_| SendPacketError::InvalidBody)?;
            if self.payloads.local.owns(&channel) || custom_payload::is_reserved_channel(&channel) {
                return Err(SendPacketError::ProtectedPayload {
                    id: mod_api::PayloadId(channel),
                });
            }
            if reader.remaining() > custom_payload::SERVERBOUND_LIMIT {
                return Err(SendPacketError::PayloadTooLarge {
                    size: reader.remaining() as u64,
                    limit: custom_payload::SERVERBOUND_LIMIT as u64,
                });
            }
        } else {
            play::Serverbound::decode(id, &packet.body)
                .map_err(|_| SendPacketError::InvalidBody)?;
        }
        let mut encoded = Writer::new();
        encoded.varint(id);
        encoded.bytes(&packet.body);
        let writer = self
            .writer
            .lock()
            .unwrap()
            .as_ref()
            .cloned()
            .ok_or(SendPacketError::NotConnected)?;
        writer.prepare_packet(encoded.data)
    }
    /// Publish clientbound events into a fixture session without a socket.
    #[cfg(feature = "test-payload-probe")]
    pub fn ingress_for_test(&self) -> ingress::Producer<Event> {
        self.payload_events.clone()
    }
    /// The frozen receiving turn, retaining every input credit through its actor.
    #[horizon_mod_api_macros::replaceable]
    pub fn poll(&self) -> Vec<ingress::OwnedReceipt<Event>> {
        self.events.take_turn()
    }
    /// Starts recording into `recorder`. `initialize` runs first, while the network thread
    /// can't record, so what it writes (a snapshot of the world) comes before any live packet.
    pub fn start_recording<R: PacketRecorder + 'static>(
        &self,
        recorder: R,
        initialize: impl FnOnce(&R),
    ) {
        let mut slot = self.recorder.lock().unwrap();
        initialize(&recorder);
        *slot = Some(Box::new(recorder));
    }
    /// Stop recording and finalize the `.mcpr` archive.
    pub fn stop_recording(&self) -> Option<std::io::Result<PathBuf>> {
        let rec = self.recorder.lock().unwrap().take()?;
        Some(rec.stop())
    }
    /// Stops recording like [`Self::stop_recording`], but the archive is finished on a thread
    /// of its own: `finished` runs there with how that ended. Answers at once with the
    /// recorder's status as it stopped (none: no recording).
    pub fn stop_recording_in_background(
        &self,
        finished: impl FnOnce(std::io::Result<PathBuf>) + Send + 'static,
    ) -> Option<RecorderStatus> {
        let recorder = self.recorder.lock().unwrap().take()?;
        let status = recorder.status();
        // Should no thread start, `finished` is dropped unrun and the recorder finishes its
        // archive right here as it drops.
        let spawned = std::thread::Builder::new()
            .name("Recording finalizer".into())
            .spawn(move || finished(recorder.stop()));
        if let Err(error) = spawned {
            log::warn!("A recording's archive is finished on the calling thread: {error}");
        }
        Some(status)
    }
    /// Whether recording is currently active.
    pub fn is_recording(&self) -> bool {
        self.recorder
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.is_active())
    }
    /// Status of the active recording, if any.
    pub fn recorder_status(&self) -> Option<RecorderStatus> {
        self.recorder.lock().unwrap().as_ref().map(|r| r.status())
    }
    /// Record an encoded Clientbound packet into the active recording session at current elapsed time.
    pub fn record_clientbound(&self, packet: &horizon_protocol::packets::play::Clientbound) {
        if self.is_recording() {
            let encoded = packet.encode();
            let mut reader = horizon_protocol::buf::Reader::new(&encoded);
            if let Ok(id) = reader.varint()
                && let Some(rec) = self.recorder.lock().unwrap().as_ref()
            {
                rec.record_packet(id, reader.rest());
            }
        }
    }
    /// Physical reply target, preserving this session's ordered event stream.
    pub fn payload_endpoint(&self) -> crate::raw_payloads::Endpoint {
        crate::raw_payloads::Endpoint::client(
            self.writer.clone(),
            self.configuring.clone(),
            self.payloads.clone(),
            self.payload_events.clone(),
        )
    }
    /// This physical session's frozen declarations and current epoch.
    pub fn payload_transport(&self) -> &Arc<crate::raw_payloads::Transport> {
        &self.payloads
    }
    /// Prepare a registered payload without publishing it before root commit.
    /// The caller resolves its channel against the frozen peer table first.
    pub fn prepare_payload(
        &self,
        phase: horizon_protocol::payload_negotiation::Phase,
        body: Vec<u8>,
        id: &mod_api::PayloadId,
    ) -> Result<PreparedPayload, mod_api::PayloadSendError> {
        let writer = self.writer.lock().unwrap();
        if self.configuring.load(Ordering::Relaxed)
            != (phase == horizon_protocol::payload_negotiation::Phase::Configuration)
        {
            return Err(mod_api::PayloadSendError::WrongProtocol(id.clone()));
        }
        writer
            .as_ref()
            .ok_or(mod_api::PayloadSendError::Disconnected)?
            .prepare_payload(body, id)
    }
    /// Updates the game thread's acknowledged play epoch after `Event::Reconfigured`.
    pub fn set_client_play_epoch(&self, epoch: u64) {
        self.client_play_epoch.store(epoch, Ordering::Release);
    }
    /// Send a play packet; silently dropped once the connection is gone,
    /// while the server has the connection back in configuration (a
    /// proxy switching servers), or when the game thread has not yet
    /// processed `Event::Reconfigured` for the current play epoch.
    /// Vanilla's `handleConfigurationStart` clears the level before it
    /// acknowledges, so no play packet follows the acknowledgement; one
    /// that did would reach the server as a configuration packet, and
    /// Velocity drops such a client.
    pub fn send(&self, packet: play::Serverbound) {
        self.try_send(packet);
    }

    /// Whether this play packet entered the writer queue. A successful enqueue
    /// does not tell the game whether the server will accept the action.
    #[doc(hidden)]
    pub fn try_send(&self, packet: play::Serverbound) -> bool {
        if self.debug
            && !matches!(
                packet,
                play::Serverbound::ClientTickEnd(_)
                    | play::Serverbound::MovePlayerPos(_)
                    | play::Serverbound::MovePlayerPosRot(_)
            )
        {
            eprintln!("[net] -> {packet:?}");
        }
        let body = match packet.try_encode() {
            Ok(body) => body,
            Err(error) => {
                eprintln!("[net] send refused: {error}");
                return false;
            }
        };
        let mut writer = self.writer.lock().unwrap();
        if self.configuring.load(Ordering::Acquire)
            || self.client_play_epoch.load(Ordering::Acquire)
                != self.play_epoch.load(Ordering::Acquire)
        {
            return false;
        }
        let Some(w) = writer.as_mut() else {
            return false;
        };
        if w.send(&body).is_err() {
            w.shutdown();
            return false;
        }
        true
    }
    /// Far terrain the server samples, as it offered (`Event::FarTerrain`):
    /// biomes named by this client's indices, block states below `states`.
    pub fn far_terrain(
        &self,
        offer: crate::lod_net::Offer,
        biomes: HashMap<String, u16>,
        states: u32,
    ) -> Arc<crate::lod_net::RemoteSource> {
        crate::lod_net::RemoteSource::new(self.far.clone(), offer, biomes, states)
    }
    /// The far terrain requests its samplers queued go to the server, from
    /// the game thread, among its other packets.
    pub fn send_far_terrain(&self) {
        for data in self.far.requests() {
            self.send(play::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::lod_net::CHANNEL.into(),
                data,
            }));
        }
    }
    /// The far terrain made with [`Self::far_terrain`] ends: its samplers
    /// stop waiting for the server.
    pub fn cancel_far_terrain(&self) {
        self.far.cancel();
    }
    /// The connection is configured again (a proxy's next server): requests
    /// the old server held never come back, so their slots are freed.
    pub fn reset_far_terrain(&self) {
        self.far.reset();
    }
    /// ServerboundResourcePackPacket, in whichever phase the connection is.
    pub fn send_pack_status(&self, id: u128, action: i32) {
        let status = cfg::ResourcePackResponse { id, action };
        let mut writer = self.writer.lock().unwrap();
        let body = if self.configuring.load(Ordering::Relaxed) {
            cfg::Serverbound::ResourcePack(status).encode()
        } else {
            play::Serverbound::ResourcePack(status).encode()
        };
        if let Some(w) = writer.as_mut()
            && w.send(&body).is_err()
        {
            w.shutdown();
        }
    }
    /// ServerboundCustomClickActionPacket (a dialog's answer), in whichever
    /// phase the connection is.
    pub fn send_custom_click(&self, id: &str, payload: Option<horizon_core::nbt::Tag>) {
        let click = cfg::CustomClickAction {
            id: id.to_owned(),
            payload,
        };
        let mut writer = self.writer.lock().unwrap();
        let body = if self.configuring.load(Ordering::Relaxed) {
            cfg::Serverbound::CustomClickAction(click).encode()
        } else {
            play::Serverbound::CustomClickAction(click).encode()
        };
        if let Some(w) = writer.as_mut()
            && w.send(&body).is_err()
        {
            w.shutdown();
        }
    }
    /// ServerboundAcceptCodeOfConductPacket, sent in configuration.
    pub fn accept_code_of_conduct(&self) {
        let mut writer = self.writer.lock().unwrap();
        if self.configuring.load(Ordering::Relaxed)
            && let Some(w) = writer.as_mut()
            && w.send(&cfg::Serverbound::AcceptCodeOfConduct(Empty).encode())
                .is_err()
        {
            w.shutdown();
        }
    }
    /// `Connection.disconnect`: the socket closes and the game goes on at once.
    /// The reader thread is left to end on its own: on Windows a shutdown
    /// doesn't wake a read already waiting, so joining it held the window until
    /// the server dropped the connection, many seconds later.
    pub fn disconnect(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.payloads.close();
        if let Some(w) = self.writer.lock().unwrap().take() {
            w.shutdown();
        }
        drop(self.thread.take());
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// An address of the form `friend:K7QM-3XPD` joins a friend's world through
/// its invite code (Play with Friends, through a hook's [`tunnel::Resolver`]):
/// the session goes through a tunnel the client reaches on a loopback port, so
/// everything after is a plain join.
pub const FRIEND: &str = tunnel::PREFIX;

/// Whether `code` is an invite code; with `full`, only a full one (a short
/// relay code could also be a host name). Without a resolver nothing is one.
pub fn is_invite(code: &str, full: bool) -> bool {
    horizon_hooks::engine::tunnel().is_some_and(|r| r.is_code(code, full))
}

/// Whether an invite code can be joined: a resolver is registered (horizon-official registers
/// horizon-friends'). The title screen's Friends icon, which opens Join a Friend, is inactive
/// without one, as the pause menu's is without a page to share from.
pub fn joins_friends() -> bool {
    #[cfg(test)]
    if JOINS_FRIENDS_IN_TEST.get() {
        return true;
    }
    horizon_hooks::engine::tunnel().is_some()
}
#[cfg(test)]
thread_local! {
    /// A test's stand-in for a registered resolver: the registry is the process's and sealed.
    pub(crate) static JOINS_FRIENDS_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// An address as players and logs see it: a friend's invite code stays
/// out of it (its secret is in there).
pub fn shown_address(address: &str) -> String {
    match address.strip_prefix(FRIEND) {
        Some(code) => match horizon_hooks::engine::tunnel().and_then(|r| r.nameplate(code)) {
            Some(nameplate) => format!("Friend's world ({nameplate}-****)"),
            None => "Friend's world".to_owned(),
        },
        None => address.to_owned(),
    }
}

/// A disconnect reason as the log keeps it. The player sees the address they typed in the
/// "invalid address" refusal; the log, which a bug report carries, gets `<server>` instead.
pub fn logged_reason(reason: &str, key: Option<&str>) -> String {
    match key {
        Some("horizon.multiplayer.invalid_address") => "Invalid server address: <server>".into(),
        _ => reason.to_owned(),
    }
}

/// The relay the player set (`friendsRelay` in horizon.txt, beside
/// options.txt), else the resolver's (`HORIZON_RELAY_URL`). None by default.
pub fn friends_relay_setting() -> Option<String> {
    let dir = std::env::current_dir().ok()?;
    crate::ui_theme::preference(&dir, "friendsRelay")
        .filter(|r| !r.is_empty())
        .or_else(|| horizon_hooks::engine::tunnel().and_then(|r| r.relay_from_env()))
}
/// Remember the relay typed on Join a friend (empty forgets it).
pub fn save_friends_relay(relay: &str) {
    if let Ok(dir) = std::env::current_dir() {
        crate::ui_theme::set_preference(&dir, "friendsRelay", (!relay.is_empty()).then_some(relay));
    }
}

/// Reach the friend's world from the code (directly, or through a relay)
/// and open the tunnel: the loopback address to connect to, and the token to send on it first.
/// Without a resolver (a build without Play with Friends) the address is refused, never retried.
fn join_friend(
    code: &str,
    lang: &Language,
    send: &ingress::Producer<Event>,
) -> Result<(String, u16, Vec<u8>), Reason> {
    let Some(resolver) = horizon_hooks::engine::tunnel() else {
        return Err(Reason::keyed_arg(
            "horizon.multiplayer.invalid_address",
            lang,
            &shown_address(&format!("{FRIEND}{code}")),
        ));
    };
    let mut progress = |p: tunnel::Progress| {
        let key = match p {
            tunnel::Progress::Finding => "horizon.multiplayer.finding_friend",
            tunnel::Progress::Connected { direct: true } => {
                "horizon.multiplayer.connected_friend_direct"
            }
            tunnel::Progress::Connected { direct: false } => {
                "horizon.multiplayer.connected_friend_relay"
            }
        };
        status(send, &tr(lang, key));
    };
    let opened = resolver
        .open(code, friends_relay_setting(), &mut progress)
        .map_err(Reason::plain)?;
    Ok(("127.0.0.1".to_owned(), opened.port, opened.token))
}

fn status(send: &ingress::Producer<Event>, text: &str) {
    let _ = send.send(Event::Status(text.to_owned()));
}

/// Shown when an online-mode server asks a client without an account to authenticate.
pub const NOT_SIGNED_IN: &str = "This server is in online mode. Sign in with your Microsoft account in the Horizon launcher to join it.";

/// A translation, or the key itself (Language.getOrDefault).
fn tr(lang: &Language, key: &str) -> String {
    lang.get(key).cloned().unwrap_or_else(|| key.to_owned())
}

/// Why a connection ended: the shown text and, when the reason was a
/// translatable component or a known Horizon error, its translation key —
/// the auto-reconnect classifies by key (`reconnect::allowed`), the
/// English keyword scan of the text is the fallback for plain reasons.
#[derive(Clone)]
pub struct Reason {
    pub text: String,
    pub key: Option<String>,
    /// The server's disconnect component as JSON, when it sent one that reads as text.
    pub server_component: Option<String>,
    /// The exception that ended the connection (`Connection.exceptionCaught`), when one did:
    /// the game writes a disconnect report for it (`storeDisconnectionReport`). None for a
    /// kick, a timeout, a closed stream or a refusal.
    pub exception: Option<String>,
}
impl Reason {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            key: None,
            server_component: None,
            exception: None,
        }
    }
    /// A failure vanilla raises as an exception (a packet that won't decode): the text the
    /// screen shows, with `error` kept for the disconnect report.
    fn exception(text: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            exception: Some(error.into()),
            ..Self::plain(text)
        }
    }
    /// A vanilla key's text in the session's language, with the key.
    fn keyed(key: &str, lang: &Language) -> Self {
        Self {
            text: tr(lang, key),
            key: Some(key.to_owned()),
            server_component: None,
            exception: None,
        }
    }
    /// A Horizon key's text with a `%s` argument filled.
    fn keyed_arg(key: &str, lang: &Language, arg: &str) -> Self {
        let mut r = Self::keyed(key, lang);
        r.text = r.text.replacen("%s", arg, 1);
        r
    }
    /// A peer-state cap refusal (cookies, registries): keyed permanent, so
    /// auto-reconnect never retries a server that will only hit it again.
    fn peer_limit(lang: &Language, detail: String) -> Self {
        Self::keyed_arg("horizon.multiplayer.peer_state_too_large", lang, &detail)
    }
    /// Wraps the session service's reason in vanilla's login failure message.
    /// Auto-reconnect uses the reason key, treating rate limits like temporary
    /// outages and other plain-text refusals as permanent.
    fn login_failure(error: crate::auth::JoinError, lang: &Language) -> Self {
        let wrapper = "disconnect.loginFailedInfo";
        let (reason, key) = match error.reason() {
            Ok(key) => (tr(lang, key), key),
            Err(message) if matches!(error, crate::auth::JoinError::RateLimited { .. }) => (
                message.to_owned(),
                "disconnect.loginFailedInfo.serversUnavailable",
            ),
            Err(message) => (message.to_owned(), wrapper),
        };
        Self {
            text: plain(&translatable(wrapper, &[&reason]), lang),
            key: Some(key.to_owned()),
            server_component: None,
            exception: None,
        }
    }
    /// A server's disconnect component: the resolved text and the
    /// `translate` key when the component named one (servers' literal
    /// kicks have none; their text is the server's own language).
    fn component(reason_json: &str, lang: &Language) -> Self {
        match serde_json::from_str::<serde_json::Value>(reason_json) {
            Ok(v) => {
                let text = json_text(&v, lang);
                let root = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
                Self {
                    server_component: (!text.is_empty()).then(|| reason_json.to_owned()),
                    text: if text.is_empty()
                        && !is_json_component(&v, 0)
                        && !reason_json.trim().is_empty()
                    {
                        reason_json.chars().take(200).collect()
                    } else {
                        text
                    },
                    key: root
                        .get("translate")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    exception: None,
                }
            }
            Err(_) => Self::plain(reason_json),
        }
    }
    /// The play/configuration phases' disconnect: the reason arrives as
    /// an NBT component.
    fn tag(tag: &Tag, lang: &Language) -> Self {
        let key = match tag {
            Tag::Compound(map) => map
                .get(&JavaString::from("translate"))
                .and_then(|t| match t {
                    Tag::String(s) => s.to_string().ok(),
                    _ => None,
                }),
            _ => None,
        };
        Self {
            text: plain(tag, lang),
            key,
            server_component: Some(component_json(tag).to_string()),
            exception: None,
        }
    }
}

/// A component's NBT as the JSON `Text` reads: `NbtOps`' `{"": value}` wrappers from mixed
/// lists unwrapped, and bytes booleans only as style flags (else a number argument).
fn component_json(tag: &Tag) -> serde_json::Value {
    use serde_json::Value;
    match tag {
        Tag::Byte(b) => Value::from(*b),
        Tag::List(items) => Value::Array(items.iter().map(component_json).collect()),
        Tag::Compound(map) => {
            if let (1, Some(wrapped)) = (map.len(), map.get(&JavaString::from(""))) {
                return component_json(wrapped);
            }
            let object = map.iter().map(|(key, value)| {
                let key = key.to_string_lossy();
                let flag = matches!(
                    key.as_str(),
                    "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                );
                let value = match value {
                    Tag::Byte(b) if flag => Value::Bool(*b != 0),
                    value => component_json(value),
                };
                (key, value)
            });
            Value::Object(object.collect())
        }
        other => crate::scoreboard::tag_to_json(other),
    }
}

/// `ConnectScreen.connect`'s log line, as vanilla writes it from its "Server Connector #N" thread:
/// the address as the player gave it, and the port (25565 when none was given), before any SRV
/// lookup. Other launchers read the last one from `latest.log` to offer the server again.
fn connecting_line(host: &str, port: u16) -> String {
    format!("Connecting to {host}, {port}")
}
fn log_connecting(host: &str, port: u16) {
    // ConnectScreen.UNIQUE_THREAD_ID: the first connector is #1.
    static CONNECTORS: AtomicU32 = AtomicU32::new(0);
    let n = CONNECTORS.fetch_add(1, Ordering::Relaxed) + 1;
    crate::logging::write_as(
        &format!("Server Connector #{n}"),
        log::Level::Info,
        &connecting_line(host, port),
    );
}

/// `Connection$1.initChannel`: a client socket's pipeline starts with
/// `ReadTimeoutHandler(30)`. A server sends a keep-alive every 15 s, so one
/// that sends nothing for 30 s has frozen or dropped off the network.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// `ConnectScreen.startConnecting`: the socket to a server, with `read_timeout`
/// ([`READ_TIMEOUT`]) on every read. The friends relay supplies a concrete
/// endpoint, not a Minecraft hostname, so it skips the SRV lookup. Returns the
/// resolved host and port for `ConnectScreen`'s login handshake.
/// Opens a multiplayer connection, returning the address selected for login.
/// Relay endpoints skip SRV; status callers keep their original handshake address.
#[horizon_mod_api_macros::replaceable]
fn open_server_socket(
    host: &str,
    port: u16,
    timeout: Duration,
    relayed: bool,
) -> horizon_protocol::Result<(Connection, String, u16)> {
    if relayed {
        Connection::connect(host, port, timeout).map(|c| (c, host.to_owned(), port))
    } else {
        Connection::connect_server_with_address(host, port, timeout)
    }
}

fn connect_tcp(
    host: &str,
    port: u16,
    relayed: bool,
    read_timeout: Duration,
) -> horizon_protocol::Result<(Connection, String, u16)> {
    let (c, host, port) = open_server_socket(host, port, Duration::from_secs(10), relayed)?;
    c.reader.set_read_timeout(Some(read_timeout))?;
    Ok((c, host, port))
}

/// Why opening the socket failed. `ConnectScreen.startConnecting`: an address that resolves to
/// nothing ends with `disconnect.genericReason` around `disconnect.unknownHost` ("Unknown host"
/// in the player's language); any other failure keeps its message.
fn connect_failed(e: &horizon_protocol::Error, lang: &Language) -> Reason {
    if e.is_unknown_host() {
        let unknown = tr(lang, "disconnect.unknownHost");
        Reason {
            text: plain(&translatable("disconnect.genericReason", &[&unknown]), lang),
            key: Some("disconnect.unknownHost".to_owned()),
            server_component: None,
            exception: None,
        }
    } else {
        Reason::plain(e.to_string())
    }
}

/// Joining servers of older releases is on by default.
/// `HORIZON_OLDER_SERVERS=0` turns it off.
pub fn older_servers_enabled() -> bool {
    older_servers_setting(std::env::var_os("HORIZON_OLDER_SERVERS").as_deref())
}

/// [`older_servers_enabled`] for a given `HORIZON_OLDER_SERVERS` value: only `0` turns it off.
fn older_servers_setting(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// The adapter pinned by a `HORIZON_SERVER_PROTOCOL` value, for servers behind a proxy whose ping reports
/// the client's own protocol. `None`: unset or not a known protocol, so the caller pings as usual;
/// `Some(None)`: pinned to the current protocol, so no adapter.
fn pinned_older_server(
    value: Option<&str>,
) -> Option<Option<horizon_protocol::adapter::ServerVersion>> {
    use horizon_protocol::adapter::ServerVersion;
    let protocol = value?.trim().parse::<i32>().ok()?;
    let version = ServerVersion::from_protocol(protocol)?;
    Some((version != ServerVersion::Current).then_some(version))
}

/// The older release a server speaks, by its status ping, when Horizon can translate it; `None` for the
/// pinned version, an unknown one, a failed ping, or with the feature off.
fn older_server(
    address: &str,
    keep_on_disk: bool,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    if !older_servers_enabled() {
        return None;
    }
    // Behind a proxy (Velocity) the ping reports the client's own protocol: let the user pin the server's.
    if let Some(pinned) =
        pinned_older_server(std::env::var("HORIZON_SERVER_PROTOCOL").ok().as_deref())
    {
        return pinned;
    }
    server_version::ask(address, keep_on_disk)
}

/// The release a status ping states. horizon-server's proxy answers for a game that is restarting with the
/// protocol it was asked in and its own release's name, so that name counts when it is an older release's.
/// Other proxies echo the protocol too and name the releases they take (`Velocity 1.7.2-26.3`): the newest
/// of them is one the server accepts.
fn pinged_version(
    protocol: i32,
    name: Option<&str>,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    use horizon_protocol::adapter::ServerVersion;
    let version = ServerVersion::from_protocol(protocol)?;
    if version != ServerVersion::Current {
        return Some(version);
    }
    let named = name.and_then(|name| {
        let release = newest_in_range(name).unwrap_or(name);
        ServerVersion::ALL.into_iter().find(|v| v.name() == release)
    });
    Some(named.unwrap_or(version))
}

/// The upper end of the release range a status name ends with (`Velocity-CTD 1.21-26.3`: `26.3`).
/// `None` when what stands before the last dash is no release number (`Paper-26.3`).
fn newest_in_range(name: &str) -> Option<&str> {
    let (rest, newest) = name.rsplit_once('-')?;
    let oldest = rest.split_whitespace().next_back()?;
    let is_release = oldest.contains('.')
        && oldest
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    is_release.then(|| newest.trim())
}

/// `Connection.exceptionCaught`: a read that timed out ends with
/// `disconnect.timeout`, any other failure with `disconnect.genericReason`
/// ("Internal Exception: ...") and the exception kept for its report
/// (`ClientCommonPacketListenerImpl.createDisconnectionInfo`); a stream the server closed ends
/// with `disconnect.endOfStream` (`Connection.channelInactive`).
fn connection_lost(e: horizon_protocol::Error, lang: &Language) -> Reason {
    if e.is_timed_out() {
        Reason::plain(tr(lang, "disconnect.timeout"))
    } else if e.is_end_of_stream() {
        Reason::plain(tr(lang, "disconnect.endOfStream"))
    } else {
        Reason::exception(
            plain(
                &translatable(
                    "disconnect.genericReason",
                    &[&format!("Internal Exception: {e}")],
                ),
                lang,
            ),
            e.to_string(),
        )
    }
}

/// How many times one login waits out a session-service 429 before the
/// disconnect stands (auto-reconnect, when the player enabled that extra,
/// may then retry the whole connection on its own back-off).
const RATE_LIMIT_MAX_WAITS: usize = 3;
/// The waits when a 429 carried no readable `Retry-After`.
const RATE_LIMIT_BACKOFF: [Duration; RATE_LIMIT_MAX_WAITS] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];
/// No wait is shorter than this, however small the header's ask: a
/// `Retry-After: 0` would otherwise spin straight back into the limit.
const RATE_LIMIT_MIN_WAIT: Duration = Duration::from_secs(1);
/// How often a rate-limit wait re-checks for cancellation.
const RATE_LIMIT_POLL: Duration = Duration::from_millis(100);

/// The next rate-limit wait (`waits_done` waits already made for this
/// login): the header's ask, clamped, else the back-off for this-many-th
/// wait. None once the waits are used up.
fn next_rate_limit_wait(retry_after: Option<Duration>, waits_done: usize) -> Option<Duration> {
    if waits_done >= RATE_LIMIT_MAX_WAITS {
        return None;
    }
    Some(match retry_after {
        Some(wait) => wait.clamp(RATE_LIMIT_MIN_WAIT, crate::auth::MAX_RETRY_AFTER),
        None => RATE_LIMIT_BACKOFF[waits_done.min(RATE_LIMIT_BACKOFF.len() - 1)],
    })
}

/// Sleep out `delay` in [`RATE_LIMIT_POLL`] chunks, reporting what is left
/// before each, so a cancellation lands within one chunk instead of after
/// the whole wait. Err(()) is that cancellation.
fn wait_cancellable(
    delay: Duration,
    cancelled: &AtomicBool,
    mut sleep: impl FnMut(Duration),
    mut progress: impl FnMut(Duration),
) -> Result<(), ()> {
    let mut remaining = delay;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(());
        }
        if remaining.is_zero() {
            return Ok(());
        }
        progress(remaining);
        let chunk = remaining.min(RATE_LIMIT_POLL);
        sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
}

/// The reason a cancelled login ends with (`connect_screen_click`'s
/// `connect.aborted`); the disconnect is already shown by then, so this
/// text only stands if the session survived the cancel.
fn aborted(lang: &Language) -> Reason {
    Reason::keyed("connect.aborted", lang)
}

/// Wait out one 429 on the connecting screen, counting down in its status
/// text (its Cancel button stays up the whole time); Err is the player's
/// cancel, which ends the wait at once.
fn wait_out_rate_limit(
    lang: &Language,
    send: &ingress::Producer<Event>,
    delay: Duration,
    cancelled: &AtomicBool,
) -> Result<(), Reason> {
    let template = tr(lang, "horizon.multiplayer.session_rate_limited");
    let mut shown: Option<u64> = None;
    wait_cancellable(delay, cancelled, std::thread::sleep, |remaining| {
        let secs = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
        if shown != Some(secs) {
            shown = Some(secs);
            status(send, &template.replacen("%s", &secs.to_string(), 1));
        }
    })
    .map_err(|()| aborted(lang))
}

/// `ClientHandshakePacketListenerImpl.authenticateServer`, waiting out a 429
/// where one is owed: on a fresh socket the wait (and the fresh handshake
/// after it) is the caller's, so the 429 comes back as `Ok(Some(error))`;
/// over a local pipe, which cannot be reopened, the join is retried in place.
/// A LAN entry that goes on after a failed join keeps doing so at once, rate
/// limit included. `Ok(None)`: joined, or going on without it.
fn join_server_waiting(
    auth: Option<&AuthSession>,
    hash: &str,
    lan: bool,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cancelled: &AtomicBool,
    fresh_socket: bool,
    rate_limit_waits: &mut usize,
) -> Result<Option<crate::auth::JoinError>, Reason> {
    let Some(account) = auth else {
        // No account: nothing joins, LAN included.
        return Err(Reason::keyed("horizon.multiplayer.not_signed_in", lang));
    };
    early_join::settle();
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        match crate::auth::join_server(account, hash) {
            Ok(()) => return Ok(None),
            Err(error) => {
                let retry_after = error.retry_after();
                if matches!(error, crate::auth::JoinError::RateLimited { .. })
                    && !continues_after_failed_join(lan, true)
                    && let Some(delay) = next_rate_limit_wait(retry_after, *rate_limit_waits)
                {
                    if fresh_socket {
                        return Ok(Some(error));
                    }
                    wait_out_rate_limit(lang, send, delay, cancelled)?;
                    *rate_limit_waits += 1;
                    continue;
                }
                let reason = Reason::login_failure(error, lang);
                if !continues_after_failed_join(lan, true) {
                    return Err(reason);
                }
                log::warn!("Authentication failed: {}", reason.text);
                return Ok(None);
            }
        }
    }
}

/// How one login attempt on a fresh socket ended ([`login_once`]).
enum LoginAttempt {
    /// Logged in: the connection and its profile, for the configuration
    /// phase [`run`] drives next.
    LoggedIn(Connection, login::GameProfile),
    /// The login ended for good with this result (a server disconnect).
    Ended(Result<Reason, Reason>),
    /// The session service answered 429: the socket is dropped as this
    /// returns, and [`run`] waits, then starts a fresh handshake.
    RateLimited(crate::auth::JoinError),
}

/// One login on one socket (`ClientHandshakePacketListenerImpl.handleHello`):
/// connect, handshake, and log in. Err is a
/// terminal failure; Ok says how the attempt ended. A 429 the caller
/// should wait out and retry on a fresh socket comes back as
/// [`LoginAttempt::RateLimited`] with `c` dropped; over a local pipe,
/// which cannot be reopened, the join is instead waited out and retried
/// in place. `rate_limit_waits` counts the waits already made for this
/// login, across attempts.
fn login_once(
    local: Option<horizon_protocol::connection::Pipe>,
    address: &str,
    name: &str,
    auth: Option<&AuthSession>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    shared_counters: &SharedCounters,
    cookies: &Cookies,
    transferred: bool,
    lan: bool,
    reached: &AtomicU8,
    cancelled: &AtomicBool,
    rate_limit_waits: &mut usize,
    // In: the release the server named when asked again. Out, in `guess`: the one joined as
    // when it was a guess ([`server_version::changed`]).
    asked: Option<Option<horizon_protocol::adapter::ServerVersion>>,
    guess: &mut Option<Option<horizon_protocol::adapter::ServerVersion>>,
) -> Result<LoginAttempt, Reason> {
    let fresh_socket = local.is_none();
    let mut query_suffix = String::new();
    let mut early_join = None;
    let (host, port, mut c) = if let Some(pipe) = local {
        (address.to_owned(), 0, Connection::local(pipe))
    } else {
        let (host, port, token) = match address.strip_prefix(FRIEND) {
            Some(code) => join_friend(code, lang, send)?,
            None => {
                let target = if lan {
                    lan_target(address).map(|(host, port)| (host, port, String::new()))
                } else {
                    parse_address_with_query(address)
                };
                let Some((host, port, suffix)) = target else {
                    // A refusal: never retried (`horizon.multiplayer
                    // .invalid_address` is in reconnect's key list).
                    return Err(Reason::keyed_arg(
                        "horizon.multiplayer.invalid_address",
                        lang,
                        address,
                    ));
                };
                query_suffix = suffix;
                status(
                    send,
                    &tr(
                        lang,
                        if transferred {
                            "connect.transferring"
                        } else {
                            "connect.connecting"
                        },
                    ),
                );
                log_connecting(&host, port);
                (host, port, Vec::new())
            }
        };
        if let Some(account) = auth {
            crate::auth::warm_session();
            // Once: a login made again joins with the key it is shown.
            if !lan && asked.is_none() && *rate_limit_waits == 0 {
                early_join = server_version::take_key(address)
                    .and_then(|key| early_join::EarlyJoin::start(key, account));
            }
        }
        let lookup = (!address.starts_with(FRIEND)).then(|| {
            asked.map_or_else(
                || server_version::Lookup::start(address, !lan),
                server_version::Lookup::Settled,
            )
        });
        let (mut c, host, port) =
            connect_tcp(&host, port, address.starts_with(FRIEND), READ_TIMEOUT)
                .map_err(|e| connect_failed(&e, lang))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        // The tunnel's port takes only the client that sends its token first.
        if !token.is_empty() {
            c.writer
                .write_raw(&token)
                .map_err(|e| Reason::plain(e.to_string()))?;
        }
        if let Some(lookup) = lookup {
            let (version, unsure) = lookup.finish();
            *guess = unsure.then_some(version);
            if let Some(version) = version {
                log::info!("Joining {address} as a {} server", version.name());
                c.adapt(version);
            }
        }
        (host, port, c)
    };
    // ConnectScreen's connect thread hands the open connection to
    // ClientHandshakePacketListenerImpl: an end from here on is a failed login.
    reached.store(Reached::Login as u8, Ordering::Release);
    *shared_counters.lock().unwrap() = Some(c.reader.counters.clone());
    let e = |e: horizon_protocol::Error| connection_lost(e, lang);
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: format!("{host}{query_suffix}"),
            port,
            intent: if transferred {
                handshake::TRANSFER
            } else {
                handshake::LOGIN
            },
        })
        .encode(),
    )
    .map_err(e)?;
    // Vanilla's login sends the account's profile id, or the offline one.
    let uuid = auth.map_or_else(|| offline_uuid(name), |a| a.uuid);
    c.send(
        &login::Serverbound::Hello(login::ServerHello {
            name: name.to_owned(),
            uuid,
        })
        .encode(),
    )
    .map_err(e)?;
    let adapted = c.older_server().filter(|v| !v.is_pinned_layout());
    let mut pending_compression: Option<i32> = None;
    let mut pending_keys: Option<SessionKeys> = None;
    let mut rate_limited: Option<crate::auth::JoinError> = None;
    let profile = loop {
        let (id, payload) = c.recv().map_err(e)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        // Disconnect, CustomQuery and CookieRequest have the same layout in
        // every version the adapters speak: the old RSA login and the pinned
        // one share them, so only the key, compression and finished handling
        // differ below.
        {
            use horizon_protocol::ids::login::clientbound as ids;
            let shared = match id {
                ids::LOGIN_DISCONNECT | ids::CUSTOM_QUERY | ids::COOKIE_REQUEST => {
                    // The whole packet, as the pinned decoder checks it: extra bytes end the login.
                    Some(login::Clientbound::decode(id, &payload).map_err(e)?)
                }
                _ => None,
            };
            match shared {
                Some(login::Clientbound::Disconnect(d)) => {
                    return Ok(LoginAttempt::Ended(Ok(Reason::component(
                        &d.reason_json,
                        lang,
                    ))));
                }
                Some(login::Clientbound::CustomQuery(q)) => {
                    c.send(
                        &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                            transaction: q.transaction,
                            payload: None,
                        })
                        .encode(),
                    )
                    .map_err(e)?;
                    continue;
                }
                Some(login::Clientbound::CookieRequest(q)) => {
                    let payload = cookies.lock().unwrap().get(&q.key).cloned();
                    c.send(
                        &login::Serverbound::CookieResponse(login::CookieResponse {
                            key: q.key,
                            payload,
                        })
                        .encode(),
                    )
                    .map_err(e)?;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(version) = adapted {
            // An older server's login: the pre-26.4 RSA key exchange, compression packet and
            // login finished, decoded from its own layout (the adapter only renumbers ids).
            use horizon_protocol::buf::{Codec, Reader, Writer};
            let mut r = Reader::new(&payload);
            match id {
                horizon_protocol::ids::login::clientbound::KEY => {
                    status(send, &tr(lang, "connect.authorizing"));
                    let horizon_protocol::adapter::session::LegacyHello {
                        server_id,
                        public_key,
                        challenge,
                        should_authenticate,
                    } = horizon_protocol::adapter::session::LegacyHello::read(version, &payload)
                        .map_err(e)?;
                    let key = RsaPublicKey::from_der(&public_key)
                        .map_err(|err| Reason::plain(format!("Protocol error: {err}")))?;
                    let early = early_join.take().filter(|_| should_authenticate);
                    // Not the key expected: several servers may share the address, so this one is
                    // kept only when a login without an early join shows it.
                    let expected = early.as_ref().is_none_or(|early| early.key == public_key);
                    let joined = early.and_then(|early| early.finish(&server_id, &public_key));
                    if should_authenticate && server_id.is_empty() && !lan && expected {
                        server_version::keep_key(address, &public_key);
                    }
                    let secret = match joined {
                        Some(secret) => secret,
                        None => generate_secret().map_err(e)?,
                    };
                    if should_authenticate && joined.is_none() {
                        let hash = server_hash(&server_id, &secret, &public_key);
                        rate_limited = join_server_waiting(
                            auth,
                            &hash,
                            lan,
                            lang,
                            send,
                            cancelled,
                            fresh_socket,
                            rate_limit_waits,
                        )?;
                    }
                    if rate_limited.is_some() {
                        // The caller waits this out, then reopens the login.
                        break None;
                    }
                    if cancelled.load(Ordering::Acquire) {
                        return Err(aborted(lang));
                    }
                    status(send, &tr(lang, "connect.encrypting"));
                    let mut reply = Writer::new();
                    reply.byte_array(&key.encrypt(&secret).map_err(e)?);
                    reply.byte_array(&key.encrypt(&challenge).map_err(e)?);
                    c.send(
                        &login::Serverbound::Unknown(
                            horizon_protocol::ids::login::serverbound::KEY,
                            reply.data,
                        )
                        .encode(),
                    )
                    .map_err(e)?;
                    c.enable_encryption(&secret);
                }
                horizon_protocol::ids::login::clientbound::SETUP_COMPRESSION => {
                    c.set_compression(r.varint().map_err(e)?);
                }
                horizon_protocol::ids::login::clientbound::LOGIN_FINISHED => {
                    let profile = login::GameProfile::read(&mut r).map_err(e)?;
                    let _session = r.uuid().map_err(e)?;
                    reached.store(Reached::LoggedIn as u8, Ordering::Release);
                    c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                        .map_err(e)?;
                    break Some(profile);
                }
                _ => {}
            }
            continue;
        }
        match login::Clientbound::decode(id, &payload).map_err(e)? {
            // ClientboundSetupCompressionPacket: the threshold is applied with the login finished
            // packet's options, not before.
            login::Clientbound::SetupCompression(p) => pending_compression = Some(p.threshold),
            login::Clientbound::LoginFinished(p) => {
                reached.store(Reached::LoggedIn as u8, Ordering::Release);
                // The keys are installed once; a second encryption bit finds none.
                horizon_protocol::login_client::apply_connection_options(
                    &mut c,
                    p.options,
                    pending_compression,
                    pending_keys
                        .take_if(|_| p.options & OPTION_ENCRYPTION != 0)
                        .as_ref(),
                    &login::Serverbound::LoginAcknowledged(Empty).encode(),
                )
                .map_err(e)?;
                break Some(p.profile);
            }
            // ClientboundKeyPacket: the server's X25519 key and salt. The client answers with its own
            // key and the HKDF integrity digest, then the server names the options to switch on.
            login::Clientbound::Key(hello) => {
                status(send, &tr(lang, "connect.authorizing"));
                let server_key = public_key_from_der(&hello.public_key)
                    .map_err(|err| Reason::plain(format!("Protocol error: {err}")))?;
                let exchange = KeyExchange::generate().map_err(e)?;
                let shared = exchange.agree(&server_key).map_err(e)?;
                let client_der = exchange.public_key_der();
                let keys = SessionKeys::derive(
                    &shared,
                    SessionInfo {
                        protocol: c.session_protocol(),
                        salt: hello.salt,
                        authentication_requested: hello.should_authenticate,
                    },
                    Peer {
                        name: &hello.server_id,
                        key_der: &hello.public_key,
                    },
                    Peer {
                        name,
                        key_der: &client_der,
                    },
                );
                let digest = keys.integrity_digest();
                if hello.should_authenticate {
                    let hash = keys.authentication_digest();
                    rate_limited = join_server_waiting(
                        auth,
                        &hash,
                        lan,
                        lang,
                        send,
                        cancelled,
                        fresh_socket,
                        rate_limit_waits,
                    )?;
                }
                if rate_limited.is_some() {
                    // The caller waits this out, then reopens the login.
                    break None;
                }
                if cancelled.load(Ordering::Acquire) {
                    return Err(aborted(lang));
                }
                status(send, &tr(lang, "connect.encrypting"));
                c.send(
                    &login::Serverbound::Key(login::ClientKey {
                        client_key: client_der.to_vec(),
                        signature: digest,
                    })
                    .encode(),
                )
                .map_err(e)?;
                pending_keys = Some(keys);
            }
            // ClientboundApplyOptionsPacket: the server switches encryption on at a packet boundary.
            login::Clientbound::ApplyOptions(p) => {
                // The keys are installed once; a second encryption bit finds none.
                horizon_protocol::login_client::apply_connection_options(
                    &mut c,
                    p.options,
                    pending_compression,
                    pending_keys
                        .take_if(|_| p.options & OPTION_ENCRYPTION != 0)
                        .as_ref(),
                    &login::Serverbound::OptionsApplied(Empty).encode(),
                )
                .map_err(e)?;
                status(send, &tr(lang, "connect.encrypting"));
            }
            // Handled before the old-server branch: these layouts are shared.
            login::Clientbound::Disconnect(_)
            | login::Clientbound::CustomQuery(_)
            | login::Clientbound::CookieRequest(_) => {}
            login::Clientbound::Unknown(..) => {}
        }
    };
    match profile {
        Some(profile) => Ok(LoginAttempt::LoggedIn(c, profile)),
        None => Ok(LoginAttempt::RateLimited(
            rate_limited.expect("a login that broke without a profile was rate limited"),
        )),
    }
}

/// `ClientHandshakePacketListenerImpl.handleHello`: the whole connection.
/// Ok: why it ended for good (the server's reason, or
/// a refusal no retry fixes); Err: the connection failed.
fn run(
    local: Option<horizon_protocol::connection::Pipe>,
    address: &str,
    name: &str,
    auth: Option<&AuthSession>,
    info: cfg::ClientInformation,
    lang: &Language,
    send: &ingress::Producer<Event>,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    play_epoch: &Arc<AtomicU64>,
    shared_counters: &SharedCounters,
    cookies: &Cookies,
    far: &crate::lod_net::Inbox,
    transferred: bool,
    resources: &ItemData,
    lan: bool,
    recorder: &RecorderSlot,
    payloads: &Arc<crate::raw_payloads::Transport>,
    reached: &AtomicU8,
    cancelled: &AtomicBool,
) -> Result<Reason, Reason> {
    // A 429 from the session service ends the login, not the connection:
    // wait it out on the connecting screen (cancellable there), then start
    // a fresh handshake on a fresh socket. A connection over a local pipe
    // has no fresh socket to reopen, so its login waits and retries the
    // join in place instead ([`login_once`]).
    let mut local = local;
    let mut rate_limit_waits = 0usize;
    crate::chunk_ref_net::connect(address);
    let mut asked = None;
    // The login a launch into this server began while the game loaded is the first attempt.
    let mut early = (local.is_none() && !transferred && !lan)
        .then(|| early_login::take(address, auth))
        .flatten()
        .and_then(|early| early.wait(send, shared_counters, reached, cancelled));
    let (mut c, profile) = loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        let mut guess = None;
        let attempt = if let Some((attempt, early_guess)) = early.take() {
            guess = early_guess;
            attempt
        } else {
            login_once(
                local.take(),
                address,
                name,
                auth,
                lang,
                send,
                shared_counters,
                cookies,
                transferred,
                lan,
                reached,
                cancelled,
                &mut rate_limit_waits,
                asked,
                &mut guess,
            )
        };
        // A server updated since it was pinged refuses the version it used to speak.
        if matches!(attempt, Err(_) | Ok(LoginAttempt::Ended(_)))
            && asked.is_none()
            && !cancelled.load(Ordering::Acquire)
            && let Some(used) = guess
            && let Some(version) = server_version::changed(address, used, !lan)
        {
            asked = Some(version);
            reached.store(Reached::Connecting as u8, Ordering::Release);
            continue;
        }
        match attempt? {
            LoginAttempt::LoggedIn(c, profile) => break (c, profile),
            LoginAttempt::Ended(result) => return result,
            LoginAttempt::RateLimited(error) => {
                let Some(delay) = next_rate_limit_wait(error.retry_after(), rate_limit_waits)
                else {
                    return Err(Reason::login_failure(error, lang));
                };
                reached.store(Reached::Connecting as u8, Ordering::Release);
                wait_out_rate_limit(lang, send, delay, cancelled)?;
                rate_limit_waits += 1;
            }
        }
    };
    let e = |e: horizon_protocol::Error| connection_lost(e, lang);
    status(send, &tr(lang, "connect.joining"));
    // ClientHandshakePacketListenerImpl.handleLoginFinished: the brand, then
    // vanilla's empty mod list, then the client information. Horizon's own
    // list in `configure` stays Horizon-servers-only.
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand(),
        })
        .try_encode()
        .map_err(e)?,
    )
    .map_err(e)?;
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: horizon_protocol::mod_list::VANILLA_CHANNEL.into(),
            data: horizon_protocol::mod_list::encode_vanilla(&[]),
        })
        .try_encode()
        .map_err(e)?,
    )
    .map_err(e)?;
    c.send(&cfg::Serverbound::ClientInformation(info).encode())
        .map_err(e)?;
    let (mut reader, writer) = c.split();
    *shared_writer.lock().unwrap() =
        Some(QueuedWriter::new(writer).map_err(|error| Reason::plain(error.to_string()))?);
    let registries = configure(
        &mut reader,
        shared_writer,
        configuring,
        lang,
        send,
        cookies,
        resources,
        payloads,
        true,
    )?;
    deliver(
        send,
        lang,
        Event::Joined {
            registries: Arc::new(registries),
            uuid: profile.uuid,
            name: profile.name,
        },
    )?;
    receive_play(
        &mut reader,
        shared_writer,
        configuring,
        play_epoch,
        lang,
        send,
        cookies,
        far,
        resources,
        recorder,
        payloads,
    )
}

/// One still-open bundle packet: wire id, raw frame bytes and the decoded value.
type BundleEntry = (i32, Vec<u8>, play::Clientbound);

/// Bytes an open bundle retains per packet: the raw frame, the decoded packet,
/// the entry slot and the event the packet will become. The final `Event::Bundle`
/// is charged the sum of its events' [`Event::ingress_charge`]s, so this keeps
/// the pre-acceptance check on the same order as the channel's own accounting.
fn bundle_entry_bytes(payload_capacity: usize, packet: &play::Clientbound) -> usize {
    use std::mem::size_of;
    payload_capacity
        .saturating_add(size_of::<play::Clientbound>())
        .saturating_add(packet.owned_heap_bytes())
        .saturating_add(size_of::<Event>())
        .saturating_add(size_of::<BundleEntry>())
        .saturating_add(8 * size_of::<(Event, ingress::ReceiveLease<Event>, usize, usize)>())
}

/// Route one game event either straight to the channel or into the open
/// bundle. A bundle is published once, after its closing delimiter, so the
/// game can only ever receive it whole.
fn emit(send: &ingress::Producer<Event>, batch: &mut Option<Vec<Event>>, event: Event) -> bool {
    match batch {
        Some(events) => {
            events.push(event);
            true
        }
        None => send.send(event).is_ok(),
    }
}

fn bundle_refusal(refused: ingress::Refused<Event>) -> Reason {
    refusal_reason(refused.reason)
}

fn refusal_reason(refusal: ingress::Refusal) -> Reason {
    match refusal {
        ingress::Refusal::Pressure => Reason::plain("bundle exceeds the incoming byte budget"),
        ingress::Refusal::Closed => Reason::plain("Disconnected"),
    }
}

/// Maximum raw bytes buffered while waiting for the ingress queue to drain so
/// `KeepAlive` packets queued behind gameplay packets can still be answered.
const KEEPALIVE_LOOKAHEAD_BYTES: usize = 4 * 1024 * 1024;
/// How long each lookahead socket read waits before re-checking whether the
/// ingress queue has room or closed.
const KEEPALIVE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Holds raw packets read ahead while the ingress queue is full, so play
/// `KeepAlive` packets behind them are still answered immediately without
/// reordering gameplay packets or relaxing the channel's byte budget.
struct KeepAliveLookahead {
    deferred: VecDeque<(i32, Vec<u8>, bool)>,
    deferred_bytes: usize,
    pending_error: Option<Reason>,
    bundle_open: bool,
}

impl KeepAliveLookahead {
    fn new() -> Self {
        Self {
            deferred: VecDeque::new(),
            deferred_bytes: 0,
            pending_error: None,
            bundle_open: false,
        }
    }

    fn take_error(&mut self) -> Option<Reason> {
        self.pending_error.take()
    }

    fn pop_front(&mut self) -> Option<(i32, Vec<u8>, bool)> {
        let entry = self.deferred.pop_front()?;
        self.deferred_bytes = self
            .deferred_bytes
            .saturating_sub(Self::entry_bytes(&entry.1));
        if self.deferred.is_empty() {
            self.bundle_open = false;
        }
        Some(entry)
    }

    fn push_back(&mut self, id: i32, payload: Vec<u8>, already_answered: bool) {
        self.deferred_bytes = self
            .deferred_bytes
            .saturating_add(Self::entry_bytes(&payload));
        self.deferred.push_back((id, payload, already_answered));
    }

    fn entry_bytes(payload: &[u8]) -> usize {
        std::mem::size_of::<(i32, Vec<u8>, bool)>().saturating_add(payload.len())
    }

    fn wait_for_room(
        &mut self,
        reader: &mut ConnReader,
        shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
        recorder: &RecorderSlot,
        send: &ingress::Producer<Event>,
        lang: &Language,
        event: Event,
        map_refusal: impl FnOnce(ingress::Refused<Event>) -> Reason,
    ) -> Result<(), Reason> {
        let event = match send.send(event) {
            Ok(()) => return Ok(()),
            Err(refused)
                if refused.reason == ingress::Refusal::Closed || !send.fits(&refused.value) =>
            {
                return Err(map_refusal(refused));
            }
            Err(refused) => refused.value,
        };
        if self.pending_error.is_some() {
            return send.send_waiting(event).map_err(map_refusal);
        }
        let previous = reader.read_timeout().unwrap_or(None);
        let result = self.poll_for_room(
            reader,
            shared_writer,
            recorder,
            send,
            lang,
            event,
            previous,
            map_refusal,
        );
        let _ = reader.set_deadline(None, previous.unwrap_or(Duration::ZERO));
        let _ = reader.set_read_timeout(previous);
        result
    }

    fn poll_for_room(
        &mut self,
        reader: &mut ConnReader,
        shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
        recorder: &RecorderSlot,
        send: &ingress::Producer<Event>,
        lang: &Language,
        mut event: Event,
        previous: Option<Duration>,
        map_refusal: impl FnOnce(ingress::Refused<Event>) -> Reason,
    ) -> Result<(), Reason> {
        let mut last_bytes_in = reader.counters.bytes_in.load(Ordering::Relaxed);
        let mut last_byte_at = std::time::Instant::now();
        loop {
            match send.send(event) {
                Ok(()) => return Ok(()),
                Err(refused) if refused.reason == ingress::Refusal::Closed => {
                    return Err(map_refusal(refused));
                }
                Err(refused) => {
                    event = refused.value;
                }
            }
            if self.deferred_bytes >= KEEPALIVE_LOOKAHEAD_BYTES {
                return send.send_waiting(event).map_err(map_refusal);
            }
            let poll_deadline = std::time::Instant::now() + KEEPALIVE_POLL_INTERVAL;
            let _ = reader.set_deadline(Some(poll_deadline), KEEPALIVE_POLL_INTERVAL);
            let read = reader.recv();
            let now_bytes = reader.counters.bytes_in.load(Ordering::Relaxed);
            if now_bytes != last_bytes_in {
                last_bytes_in = now_bytes;
                last_byte_at = std::time::Instant::now();
            }
            match read {
                Ok((id, payload)) => {
                    if id == horizon_protocol::ids::play::clientbound::BUNDLE_DELIMITER {
                        self.bundle_open = !self.bundle_open;
                        self.push_back(id, payload, false);
                        continue;
                    }
                    if !self.bundle_open
                        && id == horizon_protocol::ids::play::clientbound::KEEP_ALIVE
                        && let Ok(packet) = play::Clientbound::decode(id, &payload)
                        && matches!(packet, play::Clientbound::KeepAlive(_))
                    {
                        if let play::Clientbound::KeepAlive(ref k) = packet
                            && let Some(w) = shared_writer.lock().unwrap().as_mut()
                        {
                            let _ = w.send(&play::Serverbound::KeepAlive(k.clone()).encode());
                        }
                        if self.deferred.is_empty() {
                            if let Some(rec) = recorder.lock().unwrap().as_ref()
                                && rec.is_active()
                            {
                                rec.received(&packet, id, &payload);
                            }
                        } else {
                            // Keep recorder stream order intact when earlier packets are already deferred.
                            self.push_back(id, payload, true);
                        }
                        continue;
                    }
                    self.push_back(id, payload, false);
                }
                Err(err) if err.is_timed_out() => {
                    if let Some(limit) = previous
                        && last_byte_at.elapsed() >= limit
                    {
                        self.pending_error = Some(connection_lost(err, lang));
                        return send.send_waiting(event).map_err(map_refusal);
                    }
                }
                Err(err) => {
                    // Retain the read error until the waiting event and any
                    // deferred packets (such as Disconnect or Transfer) drain
                    // in order.
                    self.pending_error = Some(connection_lost(err, lang));
                    return send.send_waiting(event).map_err(map_refusal);
                }
            }
        }
    }
}

/// Route one event the game must not lose: into the open bundle, or waiting
/// for room outside one, as `deliver` does (#18380).
fn emit_waiting(
    lookahead: &mut KeepAliveLookahead,
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    recorder: &RecorderSlot,
    send: &ingress::Producer<Event>,
    lang: &Language,
    batch: &mut Option<Vec<Event>>,
    event: Event,
) -> Result<(), Reason> {
    match batch {
        Some(events) => {
            events.push(event);
            Ok(())
        }
        None => lookahead.wait_for_room(reader, shared_writer, recorder, send, lang, event, |r| {
            refusal(r, lang)
        }),
    }
}

/// Publish a closed bundle as one channel item. Waiting for room keeps a
/// stalled game from turning a bundle into a connection failure (#18380); a
/// refusal still means the game never received it.
fn publish_bundle(
    lookahead: &mut KeepAliveLookahead,
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    recorder: &RecorderSlot,
    send: &ingress::Producer<Event>,
    lang: &Language,
    events: Vec<Event>,
) -> Result<(), Reason> {
    lookahead.wait_for_room(
        reader,
        shared_writer,
        recorder,
        send,
        lang,
        Event::Bundle(events.into_boxed_slice()),
        bundle_refusal,
    )
}

/// Defensive fallback for 1.21.1-layout `player_position` packets (`34..=38` bytes:
/// `x: f64, y: f64, z: f64, yaw: f32, pitch: f32, flags: u8, teleport: VarInt`).
fn decode_legacy_player_position(payload: &[u8]) -> Option<play::PlayerPosition> {
    if !(34..=38).contains(&payload.len()) {
        return None;
    }
    let mut r = horizon_protocol::buf::Reader::new(payload);
    let x = r.f64().ok()?;
    let y = r.f64().ok()?;
    let z = r.f64().ok()?;
    let yaw = r.f32().ok()?;
    let pitch = r.f32().ok()?;
    let flags = r.u8().ok()?;
    let teleport = r.varint().ok()?;
    if r.remaining() != 0 {
        return None;
    }
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || !yaw.is_finite() || !pitch.is_finite()
    {
        return None;
    }
    let f = i32::from(flags);
    Some(play::PlayerPosition {
        teleport,
        position: [x, y, z],
        delta: [0.0; 3],
        yaw,
        pitch,
        relatives: f | ((f & 7) << 5),
    })
}

fn receive_play(
    reader: &mut ConnReader,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    play_epoch: &Arc<AtomicU64>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cookies: &Cookies,
    far: &crate::lod_net::Inbox,
    resources: &ItemData,
    recorder: &RecorderSlot,
    payloads: &Arc<crate::raw_payloads::Transport>,
) -> Result<Reason, Reason> {
    // PacketBundlePacker.decode / BundlerInfo.startPacketBundling: a delimiter
    // opens a bundle, and the closing one hands every packet between them on
    // together. Vanilla holds at most 4096 sub-packets. While a bundle is open
    // its raw payloads and decoded packets are outside the ingress channel, so
    // they are counted against the channel's remaining budget before they are
    // kept; the closed bundle then travels as one channel item.
    let mut pending: VecDeque<BundleEntry> = VecDeque::new();
    let mut lookahead = KeepAliveLookahead::new();
    let mut bundling: Option<Vec<BundleEntry>> = None;
    let mut bundle_bytes = 0usize;
    let mut batch: Option<Vec<Event>> = None;
    let mut batch_left = 0usize;
    loop {
        let mut already_answered = false;
        let (id, payload, packet) = if let Some(packet) = pending.pop_front() {
            packet
        } else {
            let (id, payload) = match lookahead.pop_front() {
                Some((id, payload, answered)) => {
                    already_answered = answered;
                    (id, payload)
                }
                None => {
                    if let Some(err) = lookahead.take_error() {
                        return Err(err);
                    }
                    reader.recv().map_err(|e| connection_lost(e, lang))?
                }
            };
            if id == EXPORT_FENCE && reader.is_memory() && payload.len() == size_of::<u64>() {
                lookahead.wait_for_room(
                    reader,
                    shared_writer,
                    recorder,
                    send,
                    lang,
                    Event::Packet(Box::new(play::Clientbound::Unknown(id, payload))),
                    |r| refusal(r, lang),
                )?;
                continue;
            }
            let packet = match play::Clientbound::decode_with_payload_codecs(
                id,
                &payload,
                &payloads.local.codecs,
            ) {
                Ok(p) => p,
                Err(err) => {
                    if id == horizon_protocol::ids::play::clientbound::PLAYER_POSITION
                        && (34..=38).contains(&payload.len())
                        && shared_writer
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(|w| !w.server_version().is_pinned_layout())
                        && let Some(pos) = decode_legacy_player_position(&payload)
                    {
                        log::warn!(
                            "Decoded 1.21.1-layout player_position ({}B) via legacy fallback",
                            payload.len(),
                        );
                        play::Clientbound::PlayerPosition(pos)
                    } else {
                        if id == horizon_protocol::ids::play::clientbound::CUSTOM_PAYLOAD {
                            return Err(Reason::exception(
                                format!("custom play payload refused: {err}"),
                                err.to_string(),
                            ));
                        }
                        let name = horizon_protocol::ids::name(
                            horizon_protocol::State::Play,
                            horizon_protocol::Direction::Clientbound,
                            id,
                        )
                        .unwrap_or("?");
                        let _ = send.send(Event::DecodeError(format!(
                            "{name} ({}B): {err}",
                            payload.len()
                        )));
                        continue;
                    }
                }
            };
            if matches!(&packet, play::Clientbound::BundleDelimiter(_)) {
                match bundling.take() {
                    Some(bundle) if bundle.is_empty() => {}
                    Some(bundle) => {
                        // `bundle_bytes` stays: what its references expand to adds to it.
                        batch = Some(Vec::with_capacity(bundle.len()));
                        batch_left = bundle.len();
                        pending.extend(bundle);
                    }
                    None => {
                        bundling = Some(Vec::new());
                        bundle_bytes = 0;
                    }
                }
                continue;
            }
            if let Some(bundle) = bundling.as_mut() {
                // BundlerInfo.verifyNonTerminalPacket: a terminal packet would
                // leave the rest of the bundle unapplied. For this client the
                // only terminal play packet is StartConfiguration.
                if matches!(&packet, play::Clientbound::StartConfiguration(_)) {
                    return Err(Reason::exception(
                        "terminal packet in a bundle",
                        "terminal packet in a bundle",
                    ));
                }
                let entry = bundle_entry_bytes(payload.capacity(), &packet);
                // The queue's backlog is the game's to drain, so wait for it
                // as other packets do. Only a bundle that could never fit is
                // refused.
                send.wait_for_bytes(bundle_bytes.saturating_add(entry))
                    .map_err(refusal_reason)?;
                if bundle.len() >= 4096 {
                    return Err(Reason::exception(
                        "Too many packets in a bundle",
                        "Too many packets in a bundle",
                    ));
                }
                bundle_bytes = bundle_bytes.saturating_add(entry);
                bundle.push((id, payload, packet));
                continue;
            }
            (id, payload, packet)
        };
        // A reference becomes its chunk here, before anything records or applies it.
        let (id, payload, packet) = match crate::chunk_ref_net::ingress(&payload, &packet) {
            crate::chunk_ref_net::Ingress::Pass => (id, payload, packet),
            crate::chunk_ref_net::Ingress::Chunk(payload, packet) => {
                // In a closed bundle the chunk is staged like any entry of it.
                if batch.is_some() {
                    bundle_bytes = bundle_bytes
                        .saturating_add(bundle_entry_bytes(payload.capacity(), &packet));
                    if send.stats().reserved_bytes.saturating_add(bundle_bytes) > send.capacity() {
                        return Err(Reason::plain("bundle exceeds the incoming byte budget"));
                    }
                }
                (
                    horizon_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT,
                    payload,
                    *packet,
                )
            }
            crate::chunk_ref_net::Ingress::Miss(miss) => {
                if let Some(w) = shared_writer.lock().unwrap().as_mut() {
                    let _ = w.send(&miss.encode());
                }
                (id, payload, packet)
            }
        };
        if let Some(rec) = recorder.lock().unwrap().as_ref()
            && rec.is_active()
        {
            rec.received(&packet, id, &payload);
        }
        let reply = |p: play::Serverbound| {
            if let Some(w) = shared_writer.lock().unwrap().as_mut() {
                let _ = w.send(&p.encode());
            }
        };
        match packet {
            play::Clientbound::KeepAlive(k) => {
                if !already_answered {
                    reply(play::Serverbound::KeepAlive(k));
                }
            }
            play::Clientbound::ResourcePackPush(p) => {
                let _ = emit(send, &mut batch, Event::PackPush(p));
            }
            play::Clientbound::ResourcePackPop(p) => {
                let _ = emit(send, &mut batch, Event::PackPop(p.id));
            }
            play::Clientbound::StartConfiguration(_) => {
                payloads.wait_main();
                payloads.begin_configuration();
                let next_epoch = {
                    // The game encodes its answers by `configuring`, read under this
                    // lock: it turns only once the acknowledgement is queued, or an
                    // answer could reach the server as configuration while it still
                    // reads play (#18380).
                    let mut writer = shared_writer.lock().unwrap();
                    #[cfg(test)]
                    tests::observe_phase_at_acknowledgement(configuring);
                    if let Some(w) = writer.as_mut() {
                        w.transition_protocol(
                            horizon_protocol::payload_negotiation::Phase::Configuration,
                            &play::Serverbound::ConfigurationAcknowledged(Empty).encode(),
                        )
                        .map_err(|error| connection_lost(error, lang))?;
                    }
                    let next_epoch = play_epoch.fetch_add(1, Ordering::AcqRel) + 1;
                    configuring.store(true, Ordering::Release);
                    next_epoch
                };
                // Past the budget rather than waiting for it: configuration's keepalives
                // and known packs are answered on this thread, while the game is stalled
                // too. The game still gets the notice, in order.
                send.send_over_budget(Event::Reconfiguring)
                    .map_err(|refused| refusal(refused, lang))?;
                let registries = configure(
                    reader,
                    shared_writer,
                    configuring,
                    lang,
                    send,
                    cookies,
                    resources,
                    payloads,
                    false,
                )?;
                lookahead.wait_for_room(
                    reader,
                    shared_writer,
                    recorder,
                    send,
                    lang,
                    Event::Reconfigured(next_epoch, Arc::new(registries)),
                    |r| refusal(r, lang),
                )?;
            }
            // ClientCommonPacketListenerImpl.handleRequestCookie: the stored
            // cookie (or none) goes straight back.
            play::Clientbound::CookieRequest(q) => {
                let payload = cookies.lock().unwrap().get(&q.key).cloned();
                reply(play::Serverbound::CookieResponse(cfg::CookieResponse {
                    key: q.key,
                    payload,
                }));
            }
            play::Clientbound::StoreCookie(p) => {
                if let Err(detail) = store_cookie(cookies, p.key, p.payload) {
                    // The payload arm's rule: a closed bundle's staged
                    // events before this packet are published first, then
                    // the refusal ends the connection.
                    if let Some(events) = batch.take()
                        && !events.is_empty()
                    {
                        publish_bundle(
                            &mut lookahead,
                            reader,
                            shared_writer,
                            recorder,
                            send,
                            lang,
                            events,
                        )?;
                    }
                    return Err(Reason::peer_limit(lang, detail));
                }
            }
            play::Clientbound::ServerLinks(p) => {
                let _ = emit(send, &mut batch, Event::ServerLinks(p.links));
            }
            // ClientCommonPacketListenerImpl.handleTransfer: the connection
            // ends and the game connects to the other address.
            play::Clientbound::Transfer(p) => {
                // The transfer is the last event the game sees on this
                // connection. A closed bundle's events are still staged on
                // `batch` until its final packet is handled, so publish them
                // together with the transfer here; the terminal return would
                // otherwise drop them. Outside a bundle the transfer stays a
                // standalone event.
                let transfer = Event::Transfer {
                    host: p.host,
                    port: p.port,
                };
                match batch.take() {
                    Some(mut events) => {
                        events.push(transfer);
                        // A refused bundle did not deliver a transfer target.
                        // Do not report a successful handoff in that case.
                        publish_bundle(
                            &mut lookahead,
                            reader,
                            shared_writer,
                            recorder,
                            send,
                            lang,
                            events,
                        )?;
                    }
                    None => {
                        let _ = send.send(transfer);
                    }
                }
                return Ok(Reason::keyed("disconnect.transfer", lang));
            }
            play::Clientbound::Disconnect(d) => {
                // The disconnect is the last event the game sees on this
                // connection. A closed bundle's events are still staged on
                // `batch` until its final packet is handled, so publish them
                // together with the disconnect here; the terminal return would
                // otherwise drop them. Outside a bundle the disconnect stays
                // the standalone event the session publishes after this
                // returns.
                let reason = Reason::tag(&d.reason, lang);
                if let Some(mut events) = batch.take() {
                    events.push(Event::Disconnected {
                        reason: reason.text.clone(),
                        key: reason.key.clone(),
                        component: reason.server_component.clone(),
                        from_server: true,
                        exception: None,
                    });
                    publish_bundle(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        events,
                    )?;
                }
                return Ok(reason);
            }
            play::Clientbound::CustomPayload(p) if p.channel == "minecraft:brand" => {
                // A brand packet inside a closed bundle belongs to the
                // bundle's batch so it keeps its packet order; a brand outside
                // a bundle is still published directly.
                if batch.is_some() {
                    if let Some(event) = brand_event(&p) {
                        let _ = emit(send, &mut batch, event);
                    }
                } else {
                    receive_brand(&p, send);
                }
            }
            // Read already, above (`chunk_ref_net`).
            play::Clientbound::CustomPayload(p)
                if p.channel == horizon_protocol::chunk_ref::CHANNEL => {}
            // A far tile, straight to the sampler waiting for it.
            play::Clientbound::CustomPayload(p) if p.channel == crate::lod_net::CHANNEL => {
                far.deliver(p.data);
            }
            play::Clientbound::CustomPayload(payload) => {
                let endpoint = crate::raw_payloads::Endpoint::client(
                    shared_writer.clone(),
                    configuring.clone(),
                    payloads.clone(),
                    send.clone(),
                );
                // A bundle owns its application payloads: a MAIN payload
                // becomes the bundle's own `RawPayload` event, and what a
                // NETWORK handler publishes on main is staged into the batch.
                // Either way it travels inside `Event::Bundle`, in packet
                // order, never as its own ingress item ahead of the bundle.
                let staged = batch.is_some().then(|| Arc::new(Mutex::new(Vec::new())));
                let delivered = match receive_application(
                    &endpoint,
                    horizon_protocol::payload_negotiation::Phase::Play,
                    payload,
                    send,
                    staged.as_ref(),
                ) {
                    Ok(delivered) => delivered,
                    // The payload ends the connection. A closed bundle's
                    // events before it are still staged on `batch`, so
                    // publish them first, as the Transfer and Disconnect
                    // arms do; the error return would otherwise drop them.
                    Err(reason) => {
                        if let Some(events) = batch.take()
                            && !events.is_empty()
                        {
                            publish_bundle(
                                &mut lookahead,
                                reader,
                                shared_writer,
                                recorder,
                                send,
                                lang,
                                events,
                            )?;
                        }
                        return Err(reason);
                    }
                };
                if let Some(staged) = staged
                    && let Some(batch) = batch.as_mut()
                {
                    batch.extend(std::mem::take(&mut *staged.lock().unwrap()));
                }
                if let Some(payload) = delivered.map(|payload| {
                    Event::Packet(Box::new(play::Clientbound::CustomPayload(payload)))
                }) {
                    emit_waiting(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        &mut batch,
                        payload,
                    )?;
                }
            }
            other => emit_waiting(
                &mut lookahead,
                reader,
                shared_writer,
                recorder,
                send,
                lang,
                &mut batch,
                Event::Packet(Box::new(other)),
            )?,
        }
        if batch_left > 0 {
            batch_left -= 1;
            if batch_left == 0 {
                let events = batch.take().unwrap_or_default();
                if !events.is_empty() {
                    publish_bundle(
                        &mut lookahead,
                        reader,
                        shared_writer,
                        recorder,
                        send,
                        lang,
                        events,
                    )?;
                }
            }
        }
    }
}

/// Hands the game an event it must not lose (a packet, a registry snapshot). While its
/// incoming queue is full this waits, so the connection stops being read and the
/// server's flow control holds it back: a game that stalls (a shader pack compiling)
/// while a world's first view streams in no longer ends the connection (#18380).
/// Events main already dropped under pressure keep `send`, so keepalives are still
/// answered behind them.
fn deliver(send: &ingress::Producer<Event>, lang: &Language, event: Event) -> Result<(), Reason> {
    send.send_waiting(event)
        .map_err(|refused| refusal(refused, lang))
}

fn publish_disconnect(send: &ingress::Producer<Event>, why: Reason, from_server: bool) {
    // The game may be retaining every ordinary receive lease behind an export
    // fence. Keep the disconnect ordered, but publish it in the control allowance.
    let _ = send.send_over_budget(Event::Disconnected {
        reason: why.text,
        key: why.key,
        component: why.server_component,
        from_server,
        exception: why.exception,
    });
}

/// Why an event the game must get was refused. One larger than the whole incoming queue
/// is keyed, so auto-reconnect never retries it: the next attempt would hit it again.
fn refusal(refused: ingress::Refused<Event>, lang: &Language) -> Reason {
    match refused.reason {
        ingress::Refusal::Pressure => Reason::keyed_arg(
            "horizon.multiplayer.incoming_too_large",
            lang,
            &refused.value.ingress_charge().to_string(),
        ),
        ingress::Refusal::Closed => Reason::plain("Disconnected"),
    }
}

fn receive_application(
    endpoint: &crate::raw_payloads::Endpoint,
    phase: horizon_protocol::payload_negotiation::Phase,
    payload: cfg::CustomPayload,
    send: &ingress::Producer<Event>,
    bundle: Option<&Arc<Mutex<Vec<Event>>>>,
) -> Result<Option<cfg::CustomPayload>, Reason> {
    let classified =
        match crate::raw_payloads::Incoming::classify(endpoint.transport(), phase, payload) {
            Ok(classified) => classified,
            // A Horizon server from before the negotiation may still send on a channel this
            // side declares (attachment sync goes to every Horizon-branded client): skip it,
            // since nothing was negotiated to read it with.
            Err(failure) => {
                let silent = endpoint
                    .transport()
                    .epoch()
                    .filter(|epoch| epoch.peer.silent());
                match (silent, &failure.error) {
                    (Some(epoch), mod_api::PayloadSendError::UnsupportedPeer(_)) => {
                        if epoch.peer.first_skip() {
                            log::info!(
                                "Skipping {}: the server did not negotiate it",
                                failure.id.0
                            );
                        }
                        return Ok(None);
                    }
                    _ => return Err(Reason::plain(failure.to_string())),
                }
            }
        };
    match classified {
        crate::raw_payloads::Classified::Other(payload) => Ok(Some(payload)),
        crate::raw_payloads::Classified::Application(incoming) => {
            match bundle {
                // A bundled MAIN handler is applied by the game inside the
                // group; its payload event is the bundle's own, so the handler
                // never runs on the network executor and never publishes on
                // the ordinary stream.
                Some(staged)
                    if matches!(&incoming.body, crate::raw_payloads::Body::Payload(_))
                        && incoming.receiver.thread == mod_api::HandlerThread::Main =>
                {
                    staged
                        .lock()
                        .unwrap()
                        .push(Event::RawPayload(Box::new(incoming)));
                }
                // A NETWORK handler still runs on this executor, in sub-packet
                // order, but everything it enqueues on main joins the bundle.
                Some(staged) => crate::raw_payloads::dispatch(
                    incoming,
                    endpoint.clone(),
                    crate::raw_payloads::MainQueue::client_bundled(send.clone(), staged.clone()),
                ),
                None => crate::raw_payloads::dispatch(
                    incoming,
                    endpoint.clone(),
                    crate::raw_payloads::MainQueue::Client(send.clone()),
                ),
            }
            Ok(None)
        }
        // Raw channels are server-side: a client's table has none.
        crate::raw_payloads::Classified::Raw(_) => Ok(None),
    }
}

/// The configuration phase: registries, tags and known packs until the
/// server finishes it (ClientConfigurationPacketListenerImpl).
fn configure(
    reader: &mut ConnReader,
    writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cookies: &Cookies,
    resources: &ItemData,
    payloads: &Arc<crate::raw_payloads::Transport>,
    // The connection's first configuration, not a reconfiguration from play.
    initial: bool,
) -> Result<Dynamic, Reason> {
    let mut registries = Dynamic::default();
    let mut content_verified = false;
    let mut announced_mods = false;
    let mut reset_chat = false;
    payloads.begin_configuration();
    crate::chunk_ref_net::close();
    let mut negotiation =
        horizon_protocol::payload_negotiation::Negotiation::new(payloads.local.manifest.clone());
    crate::datapack_net::clear_received();
    let mut data_maps = crate::data_maps_net::Assembly::default();
    let reply = |p: cfg::Serverbound| -> Result<(), Reason> {
        match writer.lock().unwrap().as_mut() {
            Some(w) => p
                .try_encode_with_payload_codecs(&payloads.local.codecs)
                .and_then(|body| w.send(&body))
                .map_err(|e| connection_lost(e, lang)),
            None => Err(Reason::plain("Disconnected")),
        }
    };
    // The server's build, once it names it (crate::build_mismatch), and whether this end
    // named its own: both only in the first configuration.
    let mut server_build = None::<String>;
    let mut build_sent = !initial;
    // A message on horizon:payloads, after this build's name the first time.
    let send_control = |control: horizon_protocol::payload_negotiation::Control,
                        build_sent: &mut bool|
     -> Result<(), Reason> {
        if !std::mem::replace(build_sent, true) {
            reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::build_mismatch::CHANNEL.into(),
                data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
            }))?;
        }
        reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: horizon_protocol::payload_negotiation::CHANNEL.into(),
            data: control
                .encode()
                .map_err(|error| Reason::plain(error.to_string()))?,
        }))
    };
    // A failed negotiation names the missing mod, or both builds when they differ.
    let refused = |error: horizon_protocol::payload_negotiation::Error,
                   negotiation: &horizon_protocol::payload_negotiation::Negotiation,
                   server_build: &Option<String>| {
        negotiation_refused(initial, server_build.as_deref(), negotiation, &error)
    };
    // Wait for the server to initiate negotiation (either via a Query on horizon:payloads
    // or by identifying itself as Horizon via minecraft:brand) so vanilla servers receive
    // no unsolicited extension traffic.
    loop {
        let (id, payload) = reader.recv().map_err(|e| connection_lost(e, lang))?;
        match cfg::Clientbound::decode_with_payload_codecs(id, &payload, &payloads.local.codecs)
            .map_err(|e| connection_lost(e, lang))?
        {
            cfg::Clientbound::KeepAlive(k) => reply(cfg::Serverbound::KeepAlive(k))?,
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::build_mismatch::CHANNEL => {
                server_build = crate::build_mismatch::decode(&p.data);
            }
            cfg::Clientbound::CustomPayload(p)
                if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
            {
                let control = horizon_protocol::payload_negotiation::Control::decode(&p.data)
                    .map_err(|error| refused(error, &negotiation, &server_build))?;
                if let Some(control) = negotiation
                    .receive(control)
                    .map_err(|error| refused(error, &negotiation, &server_build))?
                {
                    send_control(control, &mut build_sent)?;
                }
                if let Some(accepted) = negotiation.accepted() {
                    payloads.accept(accepted).map_err(Reason::plain)?;
                }
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::content_identity::CHANNEL => {
                let hash =
                    crate::content_identity::identity(resources.root(), resources.defaults())
                        .map_err(|_| {
                            Reason::plain(crate::content_identity::MISMATCH.to_string())
                        })?;
                content_verified = crate::content_identity::decode_payload(&p.data)
                    .map_err(|error| Reason::plain(error.to_string()))?
                    == Some(hash);
                reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: crate::content_identity::CHANNEL.into(),
                    data: hash.to_vec(),
                }))?;
            }
            cfg::Clientbound::CustomPayload(p) if crate::chunk_ref_net::asked(&p) => {
                if let Some(answer) =
                    crate::chunk_ref_net::answer(&p.data).map_err(Reason::plain)?
                {
                    reply(answer)?;
                }
            }
            cfg::Clientbound::CustomPayload(p) if crate::viewed_levels_net::asked(&p) => {
                reply(crate::viewed_levels_net::answer(&p.data).map_err(Reason::plain)?)?
            }
            cfg::Clientbound::CustomPayload(p) if crate::menu_extra_net::asked(&p) => {
                reply(crate::menu_extra_net::answer(&p.data).map_err(Reason::plain)?)?;
                registries.menu_extra_revision =
                    horizon_protocol::menu_extra::negotiated_revision(&p.data)
                        .map_err(|error| Reason::plain(error.to_string()))?;
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::datapack_net::CHANNEL => {
                crate::datapack_net::accept_chunk(&p.data).map_err(Reason::plain)?;
            }
            cfg::Clientbound::CustomPayload(p) if p.channel == crate::data_maps_net::CHANNEL => {
                if let Some(bytes) = data_maps.push(&p.data).map_err(Reason::plain)? {
                    deliver(send, lang, Event::DataMaps(bytes))?;
                }
            }
            cfg::Clientbound::CustomPayload(p) => {
                let endpoint = crate::raw_payloads::Endpoint::client(
                    writer.clone(),
                    configuring.clone(),
                    payloads.clone(),
                    send.clone(),
                );
                let Some(p) = receive_application(
                    &endpoint,
                    horizon_protocol::payload_negotiation::Phase::Configuration,
                    p,
                    send,
                    None,
                )?
                else {
                    continue;
                };
                // Horizon servers use the client brand to negotiate their extensions.
                // Announce those only after the server identifies itself as Horizon.
                // Velocity appends " (Velocity)" to the brand the server announced.
                if p.channel == "minecraft:brand"
                    && horizon_protocol::buf::Reader::new(&p.data)
                        .string(32767)
                        .is_ok_and(|brand| horizon_server_brand(&brand))
                {
                    if let Some(control) = negotiation.require_protocol() {
                        send_control(control, &mut build_sent)?;
                    }
                    let mut w = horizon_protocol::buf::Writer::new();
                    w.string("horizon");
                    reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: "minecraft:brand".into(),
                        data: w.data,
                    }))?;
                    announced_mods = true;
                    // Announce before replying to known packs, even when the
                    // server has no mods. Never disclose this to vanilla servers.
                    reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: horizon_protocol::mod_list::CHANNEL.into(),
                        data: horizon_protocol::mod_list::encode(
                            &horizon_protocol::mod_list::local(),
                        ),
                    }))?;
                    // And the mods' datapack registries it has (arismoko/horizon#811).
                    if let Some(data) = crate::datapack_net::offer() {
                        reply(cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                            channel: crate::datapack_net::OFFER_CHANNEL.into(),
                            data,
                        }))?;
                    }
                }
                if announced_mods && p.channel == horizon_protocol::mod_list::CHANNEL {
                    use horizon_protocol::mod_list;
                    registries.matching_mods = mod_list::decode(&p.data)
                        .is_ok_and(|mods| mod_list::compare(&mods, &mod_list::local()).is_empty());
                }
                receive_brand(&p, send);
            }
            cfg::Clientbound::Ping(p) => reply(cfg::Serverbound::Pong(p))?,
            cfg::Clientbound::SelectKnownPacks(p) => {
                reply(cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks {
                    packs: select_known_packs(p.packs),
                }))?
            }
            cfg::Clientbound::UpdateEnabledFeatures(p) => {
                let _ = send.send(Event::Features(p.features));
            }
            cfg::Clientbound::RegistryData(mut r) => {
                fill_known_entries(&mut r, resources.root());
                type_attribute_values(&mut r);
                registries
                    .try_add(r)
                    .map_err(|detail| Reason::peer_limit(lang, detail))?;
            }
            cfg::Clientbound::UpdateTags(t) => registries.add_tags(&t),
            // handleResetChat drops the previous Play listener's saved chat.
            cfg::Clientbound::ResetChat(_) => reset_chat = !initial,
            cfg::Clientbound::CodeOfConduct(c) => {
                let _ = send.send(Event::CodeOfConduct(c.text));
            }
            // The game answers: it may prompt the player first.
            cfg::Clientbound::ResourcePackPush(p) => {
                let _ = send.send(Event::PackPush(p));
            }
            cfg::Clientbound::ResourcePackPop(p) => {
                let _ = send.send(Event::PackPop(p.id));
            }
            // The game shows it; the answer goes back from there.
            cfg::Clientbound::ShowDialog(d) => {
                let _ = send.send(Event::ShowDialog(d.dialog));
            }
            cfg::Clientbound::ClearDialog(_) => {
                let _ = send.send(Event::ClearDialog);
            }
            cfg::Clientbound::CookieRequest(q) => {
                let payload = cookies.lock().unwrap().get(&q.key).cloned();
                reply(cfg::Serverbound::CookieResponse(cfg::CookieResponse {
                    key: q.key,
                    payload,
                }))?
            }
            cfg::Clientbound::StoreCookie(p) => {
                store_cookie(cookies, p.key, p.payload)
                    .map_err(|detail| Reason::peer_limit(lang, detail))?;
            }
            cfg::Clientbound::ServerLinks(p) => {
                let _ = send.send(Event::ServerLinks(p.links));
            }
            cfg::Clientbound::Transfer(p) => {
                let _ = send.send(Event::Transfer {
                    host: p.host,
                    port: p.port,
                });
                return Err(Reason::keyed("disconnect.transfer", lang));
            }
            cfg::Clientbound::Disconnect(d) => return Err(Reason::tag(&d.reason, lang)),
            cfg::Clientbound::FinishConfiguration(_) => {
                // A Horizon server that never sent on horizon:payloads predates the
                // negotiation: play on with nothing negotiated, as on a vanilla server.
                // Only on the first configuration: a server that goes silent when it
                // reconfigures is refused as before.
                let silent = if initial {
                    negotiation.finish_allowing_silent_peer()
                } else {
                    negotiation.finish_without_offer().map(|()| false)
                }
                .map_err(|error| refused(error, &negotiation, &server_build))?;
                if silent {
                    log::info!(
                        "The server did not answer horizon:payloads: Horizon's negotiated extensions are off"
                    );
                }
                if payloads.epoch().is_none() {
                    let accepted = negotiation
                        .accepted()
                        .expect("configuration barrier freezes negotiation");
                    if silent {
                        payloads.accept_from_silent_server(accepted)
                    } else {
                        payloads.accept_negotiated(accepted, false)
                    }
                    .map_err(Reason::plain)?;
                }
                crate::datapack_net::finish_transfer().map_err(Reason::plain)?;
                data_maps.finish().map_err(Reason::plain)?;
                registries.custom_components = content_verified;
                // A failed write keeps its exception for the disconnect report.
                let mut lost = None;
                payloads
                    .finish_configuration_with(|| {
                        let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
                        let w = w.as_mut().ok_or_else(|| "Disconnected".to_owned())?;
                        w.transition_protocol(
                            horizon_protocol::payload_negotiation::Phase::Play,
                            &cfg::Serverbound::FinishConfiguration(Empty).encode(),
                        )
                        .map_err(|e| {
                            let reason = connection_lost(e, lang);
                            let text = reason.text.clone();
                            lost = Some(reason);
                            text
                        })?;
                        configuring.store(false, Ordering::Release);
                        Ok(())
                    })
                    .map_err(|text| lost.take().unwrap_or_else(|| Reason::plain(text)))?;
                // Apply the cookie when Play resumes. Waiting for queue space
                // earlier would block keepalives behind Reconfiguring.
                if reset_chat {
                    deliver(send, lang, Event::ResetChat)?;
                }
                // Configuration succeeded: the renderers draw each mob variant
                // with its entry's textures and model.
                if initial || !registries.registries.is_empty() {
                    crate::mobs::pack_variants::install_synced_looks(&registries);
                }
                return Ok(registries);
            }
            _ => {}
        }
    }
}

/// A server brand this client negotiates Horizon's protocol with. Velocity
/// appends ` (Velocity)` to the brand the server sent, so we accept both
/// `"horizon"` and `"horizon (Velocity)"` explicitly without matching
/// arbitrary `"horizon (...)"` prefixes.
pub fn horizon_server_brand(brand: &str) -> bool {
    matches!(brand, "horizon" | "horizon (Velocity)")
}

/// A failed `horizon:payloads` negotiation. A mod one end lacks is named. Else, in the first
/// configuration it names the server's build (`None`: one from before builds were named, so
/// older) and this one, unless they are the same; a reconfiguration keeps the negotiation's own
/// error.
fn negotiation_refused(
    initial: bool,
    server_build: Option<&str>,
    negotiation: &horizon_protocol::payload_negotiation::Negotiation,
    error: &horizon_protocol::payload_negotiation::Error,
) -> Reason {
    let detail = error.to_string();
    let mods = mod_api::__private::loaded_mods();
    let text =
        crate::build_mismatch::missing_mod(negotiation, error, false, mods.iter()).or_else(|| {
            let this = crate::build_mismatch::this_build();
            initial
                .then(|| crate::build_mismatch::refusal(server_build, Some(&this), &detail))
                .flatten()
        });
    match text {
        Some(text) => Reason {
            server_component: None,
            text: text.plain(),
            key: Some(crate::build_mismatch::KEY.to_owned()),
            exception: None,
        },
        None => Reason::plain(detail),
    }
}

/// The event a custom payload carries, or none for an unrelated or malformed
/// payload. `receive_brand` publishes it directly; a closed bundle stages it
/// with its other events instead.
fn brand_event(payload: &cfg::CustomPayload) -> Option<Event> {
    if payload.channel == "minecraft:brand"
        && let Ok(brand) = horizon_protocol::buf::Reader::new(&payload.data).string(32767)
    {
        Some(Event::Brand(brand))
    } else if payload.channel == horizon_protocol::quiet::CHANNEL {
        Some(Event::QuietCommands)
    } else if payload.channel == horizon_protocol::custom_book::CHANNEL {
        Some(Event::CustomBooks)
    } else if payload.channel == crate::lod_net::CHANNEL
        && let Some(offer) = crate::lod_net::Offer::decode(&payload.data)
    {
        Some(Event::FarTerrain(offer))
    } else {
        None
    }
}

#[horizon_mod_api_macros::replaceable]
fn receive_brand(payload: &cfg::CustomPayload, send: &ingress::Producer<Event>) {
    if let Some(event) = brand_event(payload) {
        let _ = send.send(event);
    }
}

/// `ClientBrandRetriever.getClientModName`: vanilla's default client brand.
fn brand() -> Vec<u8> {
    let mut w = horizon_protocol::buf::Writer::new();
    w.string("vanilla");
    w.data
}

/// Returns whether `v` is a recognisable JSON chat component (as opposed to an
/// arbitrary unknown JSON payload like `{"custom": ...}` or `null`).
fn is_json_component(v: &serde_json::Value, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    match v {
        serde_json::Value::String(_)
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_) => true,
        serde_json::Value::Array(a) => {
            !a.is_empty() && a.iter().all(|e| is_json_component(e, depth + 1))
        }
        serde_json::Value::Object(o) => [
            "text",
            "translate",
            "keybind",
            "selector",
            "score",
            "nbt",
            "object",
            "extra",
        ]
        .iter()
        .any(|k| o.contains_key(*k)),
        serde_json::Value::Null => false,
    }
}

/// Flatten a JSON chat component (login disconnects are JSON).
/// At most `horizon_protocol::text::MAX_TEXT` bytes, as `plain`: a login-phase reason from a
/// server is any JSON it likes.
pub fn json_text(v: &serde_json::Value, lang: &Language) -> String {
    let mut out = String::new();
    append_json_text(v, lang, &mut out, 0);
    out
}

fn append_json_text(v: &serde_json::Value, lang: &Language, out: &mut String, depth: usize) {
    use horizon_protocol::text::{MAX_TEXT, push_capped};
    if depth > 32 || out.len() >= MAX_TEXT {
        return;
    }
    match v {
        serde_json::Value::String(s) => push_capped(out, s),
        serde_json::Value::Bool(b) => push_capped(out, if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => push_capped(out, &n.to_string()),
        serde_json::Value::Null => {}
        serde_json::Value::Array(a) => {
            for e in a {
                if out.len() >= MAX_TEXT {
                    break;
                }
                append_json_text(e, lang, out, depth + 1);
            }
        }
        serde_json::Value::Object(o) => {
            if let Some(t) = o.get("text").and_then(serde_json::Value::as_str) {
                push_capped(out, t);
            } else if let Some(key) = o.get("translate").and_then(serde_json::Value::as_str) {
                // One budget for all the arguments, as in `horizon_protocol::text::plain`.
                let mut room = MAX_TEXT;
                let args: Vec<String> = o
                    .get("with")
                    .and_then(serde_json::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|e| {
                                let mut s = String::new();
                                if room > 0 {
                                    append_json_text(e, lang, &mut s, depth + 1);
                                    room = room.saturating_sub(s.len());
                                }
                                s
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let pattern = lang
                    .get(key)
                    .cloned()
                    .or_else(|| {
                        o.get("fallback")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| key.to_owned());
                push_capped(out, &horizon_protocol::text::format_java(&pattern, &args));
            } else if let Some(key) = o.get("keybind").and_then(serde_json::Value::as_str) {
                push_capped(out, lang.get(key).map_or(key, String::as_str));
            }
            // Vanilla leaves unresolved `selector` and `score` contents empty on the client.
            if let Some(extra) = o.get("extra").and_then(serde_json::Value::as_array) {
                for e in extra {
                    if out.len() >= MAX_TEXT {
                        break;
                    }
                    append_json_text(e, lang, out, depth + 1);
                }
            }
        }
    }
}

/// The language a session resolves server-sent components with: the selected
/// one as `lang` loaded it (`en_us` under it, packs included), so a menu title
/// the server sends as a key follows the language screen. A process with no
/// language set (a dedicated server's log) reads en_us.json.
pub fn load_language(resources: &std::path::Path) -> Language {
    if let Some(lang) = crate::lang::current() {
        return lang.map().clone();
    }
    // No language screen ran (a dedicated server's log): en_us, with
    // Horizon's own strings included — the net thread resolves keys with
    // this map (`Reason::keyed`).
    horizon_client_core::lang::Language::load(&[&resources.to_path_buf()], "en_us")
        .map()
        .clone()
}

/// Keep the release each server speaks between launches, under the game's `home`: a join then
/// need not wait for its status ping. Without this call nothing is read or written.
#[doc(hidden)]
pub fn keep_releases_in(home: &std::path::Path) {
    server_version::keep_releases_in(home);
}

/// Ask a server for its status (ServerStatusPinger): MOTD, players and the
/// round trip time in milliseconds.
/// A host name that resolves to nothing fails with [`horizon_protocol::Error::is_unknown_host`].
pub fn ping(
    address: &str,
    timeout: Duration,
) -> Result<(serde_json::Value, u128), horizon_protocol::Error> {
    let (json, pong) = ping_status(address, timeout, true)?;
    Ok((json, pong?))
}

/// [`ping`] with the status of a server that never answered the ping itself: vanilla shows what
/// arrived (`ServerStatusPinger`'s `handleStatusResponse` is its success). `keep_on_disk` is
/// whether the server's version is kept for the next start of the game.
pub fn ping_status(
    address: &str,
    timeout: Duration,
    keep_on_disk: bool,
) -> Result<(serde_json::Value, Result<u128, horizon_protocol::Error>), horizon_protocol::Error> {
    use horizon_protocol::packets::status;
    let (mut c, json) = status_exchange(address, timeout)?;
    server_version::remember(address, &json, keep_on_disk);
    let start = Instant::now();
    let mut pong = || {
        c.reader.set_deadline(Some(start + timeout), timeout)?;
        c.send(&status::Serverbound::PingRequest(status::Ping { time: 1 }).encode())?;
        let _ = c.recv()?;
        Ok(start.elapsed().as_millis())
    };
    let pong = pong();
    Ok((json, pong))
}

/// The status request and its answer, on the connection it came back on.
fn status_exchange(
    address: &str,
    timeout: Duration,
) -> Result<(Connection, serde_json::Value), horizon_protocol::Error> {
    use horizon_protocol::packets::status;
    let (host, port, query) = parse_address_with_query(address)
        .ok_or_else(|| horizon_protocol::Error::new("Invalid address"))?;
    let (mut c, _, _) = open_server_socket(&host, port, timeout, false)?;
    // For the whole answer: a server sending it a byte at a time is not waited for.
    c.reader
        .set_deadline(Some(Instant::now() + timeout), timeout)?;
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: format!("{host}{query}"),
            port,
            intent: handshake::STATUS,
        })
        .encode(),
    )?;
    c.send(&status::Serverbound::StatusRequest(Empty).encode())?;
    let (id, payload) = c.recv()?;
    let json = match status::Clientbound::decode(id, &payload)? {
        status::Clientbound::StatusResponse(s) => serde_json::from_str(&s.json)
            .map_err(|e| horizon_protocol::Error::new(e.to_string()))?,
        _ => return Err(horizon_protocol::Error::new("unexpected status reply")),
    };
    Ok((c, json))
}

/// What a server that answers only the legacy ping reports
/// (`LegacyServerPinger.Output.handleResponse`).
#[derive(Clone, Debug, PartialEq)]
pub struct LegacyStatus {
    pub protocol: i32,
    pub version: String,
    pub motd: String,
    pub players: i32,
    pub max_players: i32,
}

/// `Mth.getInt(str, default)`.
fn legacy_int(s: &str, default: i32) -> i32 {
    s.parse().unwrap_or(default)
}

/// `LegacyServerPinger.channelRead0` on the string after the 0xFF byte: split
/// on NUL (at most 6 parts) and the first part must be `§1`.
fn parse_legacy_status(text: &str) -> Option<LegacyStatus> {
    let parts: Vec<&str> = text.splitn(6, '\0').collect();
    if parts.first() != Some(&"\u{a7}1") || parts.len() < 6 {
        return None;
    }
    Some(LegacyStatus {
        protocol: legacy_int(parts[1], 0),
        version: parts[2].to_owned(),
        motd: parts[3].to_owned(),
        players: legacy_int(parts[4], -1),
        max_players: legacy_int(parts[5], -1),
    })
}

/// `LegacyProtocolUtils.writeLegacyString`: the UTF-16 length, then UTF-16BE.
fn write_legacy_string(out: &mut Vec<u8>, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for unit in units {
        out.extend_from_slice(&unit.to_be_bytes());
    }
}

/// `LegacyServerPinger.channelActive`: the 1.6 `0xFE 0x01 0xFA MC|PingHost` request.
fn legacy_ping_request(host: &str, port: u16) -> Vec<u8> {
    let mut out = vec![254, 1, 250];
    write_legacy_string(&mut out, "MC|PingHost");
    let mut payload = vec![127];
    write_legacy_string(&mut payload, host);
    payload.extend_from_slice(&i32::from(port).to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

/// `ServerStatusPinger.pingLegacyServer`: ask a server that does not answer
/// the status handshake with the pre-1.7 ping.
pub fn ping_legacy(address: &str, timeout: Duration) -> Result<LegacyStatus, String> {
    let (host, port, query) = parse_address_with_query(address).ok_or("Invalid address")?;
    let (mut c, _, _) =
        open_server_socket(&host, port, timeout, false).map_err(|e| e.to_string())?;
    let e = |e: horizon_protocol::Error| e.to_string();
    // For the whole answer, as `status_exchange` gives it.
    c.reader
        .set_deadline(Some(Instant::now() + timeout), timeout)
        .map_err(e)?;
    c.writer
        .write_raw(&legacy_ping_request(&format!("{host}{query}"), port))
        .map_err(e)?;
    let head = c.reader.read_raw(3).map_err(e)?;
    if head[0] != 255 {
        return Err("unexpected legacy reply".into());
    }
    let units = usize::from(u16::from_be_bytes([head[1], head[2]]));
    let bytes = c.reader.read_raw(units * 2).map_err(e)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_be_bytes(*p))
        .collect();
    parse_legacy_status(&String::from_utf16_lossy(&units))
        .ok_or_else(|| "unexpected legacy reply".to_owned())
}

/// `ClientHandshakePacketListenerImpl.handleHello`: a failed session join goes
/// on to encryption only for an entry picked from LAN discovery
/// (`ServerData.isLan`), and the host decides. A vanilla client always has an
/// account; Horizon without one never joins anything (Mojang's rules: no play
/// without an account that owns the game), LAN included.
fn continues_after_failed_join(lan: bool, signed_in: bool) -> bool {
    lan && signed_in
}

/// Where a LAN game's join leads: only an IP and a port from 1 to 65535 (the
/// multiplayer list passes the sender's IP and the announced port). Anything
/// else is an invalid address, so a LAN announcement never starts a host name
/// or SRV lookup.
fn lan_target(address: &str) -> Option<(String, u16)> {
    let target: std::net::SocketAddr = address.parse().ok()?;
    (target.port() != 0).then(|| (target.ip().to_string(), target.port()))
}

#[cfg(test)]
mod tests {
    use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};

    #[test]
    fn a_lan_join_takes_only_an_ip_and_a_port() {
        use super::lan_target;
        assert_eq!(
            lan_target("192.168.1.10:25565"),
            Some(("192.168.1.10".to_owned(), 25565))
        );
        assert_eq!(
            lan_target("[fe80::1]:25566"),
            Some(("fe80::1".to_owned(), 25566))
        );
        for refused in [
            "192.168.1.10:",
            "10.0.0.2:x",
            "10.0.0.2:0",
            "10.0.0.2:80:evil.example",
            "10.0.0.2:evil.example:80",
            "evil.example:25565",
            "localhost:25565",
            "",
        ] {
            assert_eq!(lan_target(refused), None, "{refused}");
        }
    }

    /// The login connection and its intention, already read. Older-server detection pings on a
    /// second connection, which may arrive first: it is dropped, leaving the release unknown.
    fn accept_login(
        listener: &std::net::TcpListener,
        timeout: Duration,
    ) -> (Connection, handshake::Intention) {
        loop {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            let mut server = Connection::from_stream(stream).unwrap();
            let (id, body) = server.recv().unwrap();
            let handshake::Serverbound::Intention(packet) =
                handshake::Serverbound::decode(id, &body).unwrap()
            else {
                panic!("expected a handshake")
            };
            if packet.intent == handshake::LOGIN {
                return (server, packet);
            }
        }
    }

    /// The server was updated since the server list pinged it, and answers no ping now.
    #[test]
    fn a_stale_remembered_release_costs_one_retry_as_the_current_one() {
        let (root, data) = empty_item_data("stale-release");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        server_version::remember(
            &address,
            &serde_json::json!({"version": {"protocol": 777, "name": "26.3"}}),
            true,
        );
        let session = Session::connect(
            &address,
            "Probe",
            None,
            cfg::ClientInformation::new(8),
            Arc::new(Language::new()),
            data,
        );
        // Every login is refused, and its protocol noted.
        let (send, protocols) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let (mut server, intention) = accept_login(&listener, Duration::from_secs(60));
                server
                    .send(
                        &login::Clientbound::Disconnect(login::Disconnect {
                            reason_json: r#"{"translate":"multiplayer.disconnect.incompatible"}"#
                                .into(),
                        })
                        .encode(),
                    )
                    .unwrap();
                send.send(intention.protocol).unwrap();
            }
        });
        let next = || protocols.recv_timeout(Duration::from_secs(20)).ok();
        assert_eq!((next(), next()), (Some(777), Some(PROTOCOL_VERSION)));
        drop(session);
        let _ = std::fs::remove_dir_all(root);
    }

    fn send_probe_login_finished(server: &mut Connection) {
        server
            .send(
                &login::Clientbound::LoginFinished(login::LoginFinished {
                    profile: login::GameProfile {
                        uuid: 1,
                        name: "Probe".into(),
                        properties: vec![],
                    },
                    session: 1,
                    options: 0,
                })
                .encode(),
            )
            .unwrap();
    }

    /// Reads a login's profile from `server` and finishes the login, without a session check.
    fn finish_login(server: &mut Connection) {
        server.recv().unwrap(); // login profile
        send_probe_login_finished(server);
        let (id, body) = server.recv().unwrap();
        assert!(matches!(
            login::Serverbound::decode(id, &body).unwrap(),
            login::Serverbound::LoginAcknowledged(_)
        ));
    }

    fn probe_account() -> Arc<AuthSession> {
        let json =
            r#"{"name":"Probe","uuid":"00000000000000000000000000000001","access_token":"none"}"#;
        Arc::new(AuthSession::parse(json).unwrap())
    }

    #[test]
    fn client_connect_pre_prevents_an_authenticated_login_while_loading() {
        struct Stop;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Stop {
            fn client_connect_pre(
                &self,
                _: &dyn mod_api::ClientHost,
                _: &mut mod_api::ClientConnectPreEvent<'_>,
            ) -> mod_api::Flow {
                mod_api::Flow::Cancel
            }
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let account = probe_account();
        let mods = vec![mod_api::ModEntry::new("stop", Box::new(Stop))];
        mod_platform::testing::with_mods(mods.into(), || {
            early_login::start(&address, account.clone(), Language::new);
            assert!(early_login::take(&address, Some(&account)).is_none());
        });
    }

    /// `--server`: the login made while the game loads is the one the connection plays on.
    #[test]
    fn a_connection_goes_on_with_the_login_made_while_loading() {
        let (root, data) = empty_item_data("early-login");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        early_login::start(&address, probe_account(), Language::new);
        let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
        finish_login(&mut server);
        // Only now is the game loaded. Its first configuration packet comes on the same socket.
        let session = Session::connect(
            &address,
            "Probe",
            Some(probe_account()),
            cfg::ClientInformation::new(8),
            Arc::new(Language::new()),
            data,
        );
        let (id, body) = server.recv().unwrap();
        assert!(matches!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand"
        ));
        assert_eq!(session.reached(), Reached::LoggedIn);
        drop(session);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Loading outlasted what a server waits for an answer: the held login is closed, and the
    /// connection makes its own.
    #[test]
    fn a_login_held_too_long_is_closed_and_made_again() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let early = early_login::start_held(&address, probe_account(), Duration::from_millis(1));
        let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
        finish_login(&mut server);
        assert!(server.recv().is_err(), "the held connection stays open");
        let (send, _events) = event_channel();
        let reached = AtomicU8::new(Reached::Connecting as u8);
        let outcome = early.wait(&send, &Mutex::new(None), &reached, &AtomicBool::new(false));
        assert!(outcome.is_none());
        assert_eq!(
            Reached::from_u8(reached.load(Ordering::Acquire)),
            Reached::Connecting
        );
    }

    #[test]
    fn connection_id_shorthand_is_replayed_in_the_intention_host() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let probe = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut c = Connection::from_stream(stream).unwrap();
            let (id, payload) = c.recv().unwrap();
            handshake::Serverbound::decode(id, &payload).unwrap()
        });
        let _ = super::ping(&format!("panel@127.0.0.1:{port}"), Duration::from_secs(2));
        let handshake::Serverbound::Intention(intention) = probe.join().unwrap() else {
            panic!("expected an intention handshake");
        };
        assert_eq!(intention.host, "127.0.0.1?_id=panel");
        assert_eq!(intention.port, port);
        assert_eq!(intention.intent, handshake::STATUS);
    }

    #[test]
    fn a_refused_address_stays_out_of_the_logged_reason() {
        // The text is in the player's language and holds what they typed; the key says which
        // refusal it is.
        let shown = "Ungültige Serveradresse: my-smp.example.com:99999";
        let key = Some("horizon.multiplayer.invalid_address");
        assert_eq!(
            logged_reason(shown, key),
            "Invalid server address: <server>"
        );
        assert_eq!(logged_reason("Timed out", None), "Timed out");
    }

    #[test]
    fn older_servers_are_on_unless_the_variable_is_zero() {
        use std::ffi::OsStr;
        assert!(super::older_servers_setting(None));
        assert!(super::older_servers_setting(Some(OsStr::new("1"))));
        assert!(!super::older_servers_setting(Some(OsStr::new("0"))));
    }

    #[test]
    fn a_restarting_older_server_is_known_by_its_release_name() {
        use horizon_protocol::adapter::ServerVersion;
        let ping = super::pinged_version;
        // horizon-server's proxy while its 26.3 game restarts, asked by this client.
        assert_eq!(
            ping(PROTOCOL_VERSION, Some("26.3")),
            Some(ServerVersion::V26_3)
        );
        assert_eq!(ping(777, Some("26.3")), Some(ServerVersion::V26_3));
        for name in [Some("26.4.1"), None] {
            assert_eq!(ping(PROTOCOL_VERSION, name), Some(ServerVersion::Current));
        }
        assert_eq!(ping(99999, Some("26.3")), None);
    }

    /// A proxy that echoes the client's protocol still names the releases it takes.
    #[test]
    fn a_proxy_naming_a_release_range_is_joined_as_its_newest_release() {
        use horizon_protocol::adapter::ServerVersion;
        let ping = |name| super::pinged_version(PROTOCOL_VERSION, Some(name));
        for (name, version) in [
            ("Velocity-CTD 1.21-26.3", ServerVersion::V26_3),
            ("Velocity 1.7.2-26.3", ServerVersion::V26_3),
            ("1.21 - 26.2", ServerVersion::V26_2),
            ("1.8-1.21.11", ServerVersion::V1_21_11),
            // Takes this release, or names none that Horizon knows.
            ("Velocity 1.7.2-26.4.1", ServerVersion::Current),
            ("Velocity 1.7.2-99.9", ServerVersion::Current),
            ("Paper-26.3", ServerVersion::Current),
            ("Velocity 1.21-", ServerVersion::Current),
            ("-26.3", ServerVersion::Current),
        ] {
            assert_eq!(ping(name), Some(version), "{name}");
        }
        // A server that states an older protocol is believed over its name.
        assert_eq!(
            super::pinged_version(776, Some("Velocity 1.7.2-26.3")),
            Some(ServerVersion::V26_2)
        );
    }

    #[test]
    fn pinned_server_protocol_is_used_only_when_known() {
        use horizon_protocol::adapter::ServerVersion;
        assert!(matches!(
            super::pinned_older_server(Some("776")),
            Some(Some(ServerVersion::V26_2))
        ));
        assert!(matches!(
            super::pinned_older_server(Some(" 776 ")),
            Some(Some(ServerVersion::V26_2))
        ));
        assert!(super::pinned_older_server(None).is_none());
        assert!(super::pinned_older_server(Some("abc")).is_none());
        assert!(super::pinned_older_server(Some("99999")).is_none());
    }

    #[test]
    fn legacy_player_position_fallback_decodes_34_byte_payload_and_rejects_short() {
        let mut w = horizon_protocol::buf::Writer::new();
        w.f64(10.5);
        w.f64(64.0);
        w.f64(-22.25);
        w.f32(90.0);
        w.f32(-15.0);
        w.u8(0b0000_0101); // relative X and Z
        w.varint(42);
        assert_eq!(w.data.len(), 34);

        let pos = super::decode_legacy_player_position(&w.data).expect("34B 1.21.1 payload");
        assert_eq!(pos.position, [10.5, 64.0, -22.25]);
        assert_eq!(pos.delta, [0.0; 3]);
        assert_eq!(pos.yaw, 90.0);
        assert_eq!(pos.pitch, -15.0);
        assert_eq!(pos.teleport, 42);
        assert_eq!(pos.relatives, 0b0000_0101 | ((0b0000_0101 & 7) << 5));

        assert!(super::decode_legacy_player_position(&[0u8; 10]).is_none());
        let mut extra = w.data.clone();
        extra.push(0);
        assert!(super::decode_legacy_player_position(&extra).is_none());

        // Coordinates whose IEEE-754 bytes start with >=0x80 (e.g. negative x) fail 26.3's
        // leading VarInt decode with "VarInt too big", not "needed "; legacy fallback must
        // still decode them when the negotiated server version is not Current.
        let mut neg = horizon_protocol::buf::Writer::new();
        neg.f64(-125_356.538_201_987_74);
        neg.f64(64.0);
        neg.f64(0.0);
        neg.f32(0.0);
        neg.f32(0.0);
        neg.u8(0);
        neg.varint(1);
        assert_eq!(neg.data.len(), 34);
        assert!(
            play::Clientbound::decode_with_payload_codecs(
                horizon_protocol::ids::play::clientbound::PLAYER_POSITION,
                &neg.data,
                &Default::default(),
            )
            .is_err()
        );
        let neg_pos =
            super::decode_legacy_player_position(&neg.data).expect("negative x legacy 34B");
        assert_eq!(neg_pos.position[0], -125_356.538_201_987_74);
    }

    use super::*;
    use horizon_world::native_load_context::DataLoadOrigin;

    #[test]
    fn session_join_retries_only_temporary_failures() {
        let lang: Language = [(
            "disconnect.loginFailedInfo".to_owned(),
            "Failed to log in: %s".to_owned(),
        )]
        .into_iter()
        .collect();
        for (status, body, message, retry) in [
            (429, "", "Status: 429", true),
            (403, "", "Status: 403", false),
            (
                403,
                r#"{"errorMessage":"Request refused"}"#,
                "Request refused",
                false,
            ),
        ] {
            let error = crate::auth::JoinError::from_response(status, body);
            let reason = Reason::login_failure(error, &lang);
            assert_eq!(reason.text, format!("Failed to log in: {message}"));
            assert_eq!(
                crate::reconnect::allowed(&reason.text, reason.key.as_deref(), false),
                retry,
                "{status} {body}",
            );
        }
        let unavailable = Reason::login_failure(crate::auth::JoinError::Unavailable, &lang);
        assert!(crate::reconnect::allowed(
            &unavailable.text,
            unavailable.key.as_deref(),
            false,
        ));
    }

    #[test]
    fn rate_limit_waits_follow_the_header_then_give_up() {
        let secs = |s: u64| Some(Duration::from_secs(s));
        // The header's ask stands, clamped at both ends.
        assert_eq!(next_rate_limit_wait(secs(30), 0), secs(30));
        assert_eq!(
            next_rate_limit_wait(secs(30), RATE_LIMIT_MAX_WAITS - 1),
            secs(30)
        );
        assert_eq!(
            next_rate_limit_wait(secs(0), 0),
            Some(RATE_LIMIT_MIN_WAIT),
            "a zero ask still waits a moment instead of spinning"
        );
        assert_eq!(
            next_rate_limit_wait(secs(9999), 0),
            Some(crate::auth::MAX_RETRY_AFTER)
        );
        // No readable header: the bounded back-off.
        assert_eq!(next_rate_limit_wait(None, 0), secs(5));
        assert_eq!(next_rate_limit_wait(None, 1), secs(10));
        assert_eq!(next_rate_limit_wait(None, 2), secs(20));
        // The waits used up: the 429 disconnect stands.
        assert_eq!(next_rate_limit_wait(secs(30), RATE_LIMIT_MAX_WAITS), None);
        assert_eq!(next_rate_limit_wait(None, RATE_LIMIT_MAX_WAITS), None);
        assert_eq!(next_rate_limit_wait(None, 99), None);
    }

    #[test]
    fn a_rate_limit_wait_ends_at_once_when_cancelled() {
        let cancelled = AtomicBool::new(false);
        let mut slept = Duration::ZERO;
        let mut calls = 0;
        let mut progress = Vec::new();
        let result = wait_cancellable(
            Duration::from_secs(30),
            &cancelled,
            |chunk| {
                slept += chunk;
                calls += 1;
                if calls == 3 {
                    cancelled.store(true, Ordering::Relaxed);
                }
            },
            |remaining| progress.push(remaining),
        );
        assert_eq!(result, Err(()));
        assert_eq!(
            slept,
            Duration::from_millis(300),
            "three polls, not the wait"
        );
        assert_eq!(progress.first(), Some(&Duration::from_secs(30)));
        assert!(
            progress.windows(2).all(|w| w[0] > w[1]),
            "the countdown decreases: {progress:?}"
        );
    }

    #[test]
    fn a_rate_limit_wait_runs_to_the_end_without_a_cancel() {
        let cancelled = AtomicBool::new(false);
        let delay = Duration::from_millis(350);
        let mut slept = Duration::ZERO;
        let mut progress = Vec::new();
        let result = wait_cancellable(
            delay,
            &cancelled,
            |chunk| slept += chunk,
            |remaining| progress.push(remaining),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(slept, delay);
        assert_eq!(
            progress,
            [
                Duration::from_millis(350),
                Duration::from_millis(250),
                Duration::from_millis(150),
                Duration::from_millis(50),
            ]
        );
    }

    #[test]
    fn a_cancelled_rate_limit_wait_never_sleeps_and_reports_aborted() {
        let lang: Language = [(
            "connect.aborted".to_owned(),
            "Connection aborted".to_owned(),
        )]
        .into_iter()
        .collect();
        let (send, _events) = event_channel();
        let cancelled = AtomicBool::new(true);
        // wait_out_rate_limit sleeps for real, so a pre-set cancel must
        // return before any sleep (and before any status) instead.
        let reason =
            wait_out_rate_limit(&lang, &send, Duration::from_secs(30), &cancelled).unwrap_err();
        assert_eq!(reason.key.as_deref(), Some("connect.aborted"));
        assert_eq!(reason.text, "Connection aborted");
        let mut slept = false;
        assert_eq!(
            wait_cancellable(
                Duration::from_secs(30),
                &cancelled,
                |_| slept = true,
                |_| {}
            ),
            Err(())
        );
        assert!(!slept, "a cancel already standing sleeps nothing");
    }

    fn empty_item_data(name: &str) -> (PathBuf, Arc<ItemData>) {
        let root =
            std::env::temp_dir().join(format!("horizon-net-data-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
        (root, data)
    }

    /// A Horizon-branded server's configuration: the brand, then `negotiation` on
    /// `horizon:payloads`, then FinishConfiguration. Returns the client's result, its
    /// transport (with the engine's declarations) and the pieces to receive play payloads.
    fn configure_with_horizon_server(
        name: &str,
        negotiation: &[Vec<u8>],
    ) -> (
        Result<Dynamic, Reason>,
        crate::raw_payloads::Endpoint,
        ingress::Producer<Event>,
    ) {
        let payloads =
            crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
        configure_on(name, &payloads, true, negotiation)
    }

    /// One configuration pass of `payloads`' connection: `initial` for the first, else a
    /// reconfiguration from play.
    fn configure_on(
        name: &str,
        payloads: &Arc<crate::raw_payloads::Transport>,
        initial: bool,
        negotiation: &[Vec<u8>],
    ) -> (
        Result<Dynamic, Reason>,
        crate::raw_payloads::Endpoint,
        ingress::Producer<Event>,
    ) {
        configure_announced(name, payloads, initial, None, negotiation, &[])
    }

    /// [`configure_on`] with a server that names its `build` before negotiating, as one
    /// does since crate::build_mismatch, and sends `registries`.
    fn configure_announced(
        name: &str,
        payloads: &Arc<crate::raw_payloads::Transport>,
        initial: bool,
        build: Option<&str>,
        negotiation: &[Vec<u8>],
        registries: &[cfg::RegistryData],
    ) -> (
        Result<Dynamic, Reason>,
        crate::raw_payloads::Endpoint,
        ingress::Producer<Event>,
    ) {
        let (root, data) = empty_item_data(name);
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let configuring = Arc::new(AtomicBool::new(true));
        let payloads = payloads.clone();
        let (send, _events) = event_channel();
        let thread = std::thread::spawn({
            let (writer, configuring, payloads, send) = (
                writer.clone(),
                configuring.clone(),
                payloads.clone(),
                send.clone(),
            );
            move || {
                configure(
                    &mut reader,
                    &writer,
                    &configuring,
                    &Language::new(),
                    &send,
                    &Cookies::default(),
                    &data,
                    &payloads,
                    initial,
                )
            }
        });
        let mut server = Connection::local(server);
        let mut brand = horizon_protocol::buf::Writer::new();
        brand.string("horizon");
        let custom = |channel: &str, data: Vec<u8>| {
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: channel.into(),
                data,
            })
            .encode()
        };
        server.send(&custom("minecraft:brand", brand.data)).unwrap();
        if let Some(build) = build {
            server
                .send(&custom(
                    crate::build_mismatch::CHANNEL,
                    crate::build_mismatch::encode(build),
                ))
                .unwrap();
        }
        // The client may already have refused and hung up: later sends can fail.
        for control in negotiation {
            let _ = server.send(&custom(
                horizon_protocol::payload_negotiation::CHANNEL,
                control.clone(),
            ));
        }
        for registry in registries {
            let _ = server.send(&cfg::Clientbound::RegistryData(registry.clone()).encode());
        }
        let _ = server.send(&cfg::Clientbound::FinishConfiguration(Empty).encode());
        let result = thread.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let endpoint =
            crate::raw_payloads::Endpoint::client(writer, configuring, payloads, send.clone());
        (result, endpoint, send)
    }

    fn attachment_sync() -> cfg::CustomPayload {
        cfg::CustomPayload {
            channel: horizon_protocol::attachment_sync::CHANNEL.into(),
            data: vec![0],
        }
    }

    /// #17892: a Horizon server from before the negotiation never sends on horizon:payloads.
    #[test]
    fn a_horizon_server_that_never_negotiates_is_joined_with_nothing_negotiated() {
        // Finishing configuration reinstalls the process-global synced looks
        // (on the configure thread): keep it out of the looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let (result, endpoint, send) = configure_with_horizon_server("raw-protocol-silent", &[]);
        if let Err(error) = result {
            panic!("older Horizon server refused: {}", error.text);
        }
        let epoch = endpoint.transport().epoch().unwrap();
        assert!(epoch.peer.silent());
        // Attachment sync is clientbound: this client must not receive it.
        assert!(!epoch.peer.engine_receives(
            horizon_protocol::payload_negotiation::Phase::Play,
            horizon_protocol::attachment_sync::CHANNEL
        ));
        // Such a server still sends attachment sync to Horizon-branded clients: skipped.
        for _ in 0..2 {
            assert!(matches!(
                receive_application(
                    &endpoint,
                    horizon_protocol::payload_negotiation::Phase::Play,
                    attachment_sync(),
                    &send,
                    None,
                ),
                Ok(None)
            ));
        }
    }

    /// The fallback is for the first configuration only: a negotiated connection whose
    /// server sends the brand again on reconfiguration and then nothing is refused.
    #[test]
    fn a_negotiated_connection_that_reconfigures_silently_is_refused() {
        // The first configuration completes and reinstalls the process-global
        // synced looks: keep it out of the looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let payloads =
            crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
        let (result, ..) = configure_on(
            "raw-protocol-reconfigure-first",
            &payloads,
            true,
            &[Control::Offer(Manifest::default()).encode().unwrap()],
        );
        if let Err(error) = result {
            panic!("current Horizon server refused: {}", error.text);
        }
        let (result, ..) = configure_on("raw-protocol-reconfigure-silent", &payloads, false, &[]);
        assert!(result.err().unwrap().text.contains("missing response"));
    }

    /// #27794: a limbo behind a proxy sends whole numbers in the smallest tag that holds them,
    /// which vanilla reads as numbers; then the lobby configures the connection again, with
    /// vanilla's own tags. Each configuration is read as its own server sent it.
    #[test]
    fn two_configurations_in_a_row_read_numbers_of_any_tag() {
        use crate::lan::data::world::Definitions;
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let double = |v: f64| Tag::Double(v.to_bits());
        let one = |registry: &str, id: &str, data: Tag| cfg::RegistryData {
            registry: format!("minecraft:{registry}"),
            entries: vec![cfg::RegistryEntry {
                id: id.into(),
                data: Some(data),
            }],
        };
        // The last keyframe's ticks, and the tags for a small, a middling and a zero number.
        let server = |timeline: &str, small: Tag, middling: Tag, zero: Tag| {
            let key = |ticks: &Tag, value: f64| {
                Tag::compound([("ticks", ticks.clone()), ("value", double(value))])
            };
            let track = Tag::compound([(
                "keyframes",
                Tag::List(vec![key(&zero, 0.25), key(&small, 0.5)]),
            )]);
            // Attributes that hold a number and a boolean, both sent as 0 and 1.
            let either = Tag::compound([(
                "keyframes",
                Tag::List(vec![Tag::compound([
                    ("ticks", zero.clone()),
                    ("value", zero.clone()),
                ])]),
            )]);
            vec![
                one(
                    "world_clock",
                    "minecraft:overworld",
                    Tag::Compound(Default::default()),
                ),
                one(
                    "timeline",
                    timeline,
                    Tag::compound([
                        ("clock", Tag::String("minecraft:overworld".into())),
                        ("period_ticks", middling.clone()),
                        (
                            "time_markers",
                            Tag::compound([("minecraft:wake_up_from_sleep", zero.clone())]),
                        ),
                        (
                            "tracks",
                            Tag::compound([
                                ("minecraft:visual/star_brightness", track),
                                ("minecraft:gameplay/sky_light_level", either.clone()),
                                ("minecraft:gameplay/creaking_active", either),
                            ]),
                        ),
                    ]),
                ),
                one(
                    "dimension_type",
                    "minecraft:overworld",
                    Tag::compound([
                        ("min_y", zero.clone()),
                        ("height", middling.clone()),
                        ("logical_height", middling),
                        ("ambient_light", zero.clone()),
                        ("monster_spawn_block_light_limit", zero),
                        ("has_skylight", Tag::Byte(0)),
                        ("has_ceiling", Tag::Byte(1)),
                    ]),
                ),
            ]
        };
        let payloads =
            crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
        let offer = [Control::Offer(Manifest::default()).encode().unwrap()];
        for (initial, timeline, small, sent) in [
            (
                true,
                "limbo:day",
                92,
                server("limbo:day", Tag::Byte(92), Tag::Short(256), Tag::Byte(0)),
            ),
            (
                false,
                "minecraft:day",
                93,
                server("minecraft:day", Tag::Int(93), Tag::Int(256), Tag::Int(0)),
            ),
        ] {
            let (result, ..) = configure_announced(
                "two-configurations",
                &payloads,
                initial,
                None,
                &offer,
                &sent,
            );
            let registries = result.unwrap_or_else(|error| panic!("{timeline}: {}", error.text));
            let definitions = Definitions::received(&registries).unwrap();
            assert_eq!(
                definitions.timelines.keys().collect::<Vec<_>>(),
                [timeline],
                "only this configuration's entries"
            );
            let day = &definitions.timelines[timeline];
            assert_eq!(day.tracks.len(), 3);
            let stars = |t: &&horizon_world::environment_timeline::Track| {
                t.attribute.id == "visual/star_brightness"
            };
            let track = day.tracks.iter().find(stars).unwrap();
            let ticks: Vec<i32> = track.keyframe_ticks().collect();
            assert_eq!(ticks, [0, small]);
            let dimension = registries.dimension(0);
            assert_eq!((dimension.min_y, dimension.height), (0, 256));
            assert!(!dimension.has_skylight && dimension.has_ceiling);
            let (_, json) = registries.dimension_json(0).unwrap();
            assert_eq!(json["monster_spawn_block_light_limit"], 0);
            assert_eq!(json["has_skylight"], false);
        }
    }

    /// A Horizon server of another build that can't negotiate: the refusal names both builds, and
    /// one that never named its build is older. Never retried.
    #[test]
    fn a_failed_negotiation_names_both_builds() {
        use horizon_protocol::payload_negotiation::RAW_PROTOCOL;
        let this = crate::build_mismatch::this_build();
        for (server, shown) in [
            (
                Some("Nightly 2000-01-01 · 0000000"),
                "Horizon Nightly 2000-01-01 · 0000000",
            ),
            (None, "an older Horizon build"),
        ] {
            let payloads =
                crate::raw_payloads::Transport::capture(crate::raw_payloads::Side::Client).unwrap();
            let (result, ..) = configure_announced(
                "build-mismatch",
                &payloads,
                true,
                server,
                &[vec![0, RAW_PROTOCOL + 1]],
                &[],
            );
            let error = result.err().unwrap();
            assert!(
                error.text.starts_with(&format!(
                    "This server runs {shown}; your game is Horizon {this}."
                )),
                "{}",
                error.text
            );
            if server.is_none() {
                assert!(
                    error
                        .text
                        .contains("The server needs updating to match your game.")
                );
            }
            assert!(error.text.contains("protocol version"));
            assert!(!crate::reconnect::allowed(
                &error.text,
                error.key.as_deref(),
                false
            ));
        }
    }

    /// #27627: a server without a mod's payload says nothing about its build.
    #[test]
    fn a_server_without_a_mod_is_refused_by_naming_the_mod() {
        use horizon_protocol::payload_negotiation::{Flow, RegistrationPhase};
        let mut builder = Manifest::builder();
        builder
            .register(
                RegistrationPhase::Play,
                "smart_inventory:action",
                Flow::ToServer,
                "1",
                false,
            )
            .unwrap();
        let local = crate::raw_payloads::Local::for_manifest(builder.finish().unwrap());
        let payloads =
            crate::raw_payloads::Transport::new(local, crate::raw_payloads::Side::Client);
        let (result, ..) = configure_announced("missing-mod", &payloads, true, None, &[], &[]);
        let error = result.err().unwrap();
        assert_eq!(
            error.text.lines().next(),
            Some(
                "This server doesn't have the mod smart_inventory, and the mod only works if the server has it too. Turn the mod off to join."
            )
        );
        assert!(
            error
                .text
                .contains("incompatible payload smart_inventory:action")
        );
        assert!(!crate::reconnect::allowed(
            &error.text,
            error.key.as_deref(),
            false
        ));
    }

    #[test]
    fn a_horizon_server_that_answers_keeps_every_check() {
        // The answering server completes configuration and reinstalls the
        // process-global synced looks: keep it out of the looks tests.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        use horizon_protocol::payload_negotiation::RAW_PROTOCOL;
        let (result, ..) = configure_with_horizon_server(
            "raw-protocol-wrong-version",
            &[vec![0, RAW_PROTOCOL + 1]],
        );
        assert!(result.err().unwrap().text.contains("protocol version"));
        // A Query without its Offer is an answer that never finished.
        let (result, ..) = configure_with_horizon_server(
            "raw-protocol-query-only",
            &[Control::Query.encode().unwrap()],
        );
        assert!(result.err().unwrap().text.contains("missing response"));
        // A server that offered without attachment sync and sends it anyway is refused.
        let (result, endpoint, send) = configure_with_horizon_server(
            "raw-protocol-answered",
            &[Control::Offer(Manifest::default()).encode().unwrap()],
        );
        if let Err(error) = result {
            panic!("current Horizon server refused: {}", error.text);
        }
        assert!(!endpoint.transport().epoch().unwrap().peer.silent());
        let Err(error) = receive_application(
            &endpoint,
            horizon_protocol::payload_negotiation::Phase::Play,
            attachment_sync(),
            &send,
            None,
        ) else {
            panic!("unnegotiated payload admitted from a server that answered");
        };
        assert!(error.text.contains("UnsupportedPeer"));
    }

    #[test]
    fn configuration_holds_mod_payload_negotiation_until_server_initiates() {
        use horizon_protocol::payload_negotiation::{Flow, Phase, RegistrationPhase};
        let mut builder = Manifest::builder();
        builder
            .register(
                RegistrationPhase::Play,
                "test:mod_payload",
                Flow::ToServer,
                "1",
                true,
            )
            .unwrap();
        let manifest = builder.finish().unwrap();
        let local = crate::raw_payloads::Local::for_manifest(manifest.clone());
        assert!(local.has_mod_declarations());

        let (root, data) = empty_item_data("hold-mod-payload-negotiation");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let client_writer = shared_writer.clone();
        let payloads =
            crate::raw_payloads::Transport::new(local, crate::raw_payloads::Side::Client);
        let client_payloads = payloads.clone();
        let thread = std::thread::spawn(move || {
            let (send, _events) = event_channel();
            configure(
                &mut reader,
                &client_writer,
                &Arc::new(AtomicBool::new(true)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &client_payloads,
                true,
            )
        });

        let mut server = Connection::local(server);
        server
            .reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();

        // Before the server initiates negotiation, a Ping must be answered first
        // with no unsolicited horizon:payloads or horizon:build packets ahead of it.
        server
            .send(&cfg::Clientbound::Ping(cfg::Ping { id: 42 }).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::Pong(cfg::Ping { id: 42 }),
            "client sent negotiation traffic before the server initiated it"
        );

        // Once the server sends a Query, the client answers with its build and declarations.
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: CHANNEL.into(),
                    data: Control::Query.encode().unwrap(),
                })
                .encode(),
            )
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::build_mismatch::CHANNEL.into(),
                data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
            })
        );
        let (id, body) = server.recv().unwrap();
        match cfg::Serverbound::decode(id, &body).unwrap() {
            cfg::Serverbound::CustomPayload(p) if p.channel == CHANNEL => {
                assert_eq!(
                    Control::decode(&p.data).unwrap(),
                    Control::Offer(manifest.clone())
                );
            }
            other => panic!("expected payload negotiation offer, got {other:?}"),
        }

        // Complete the exchange and finish configuration.
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: CHANNEL.into(),
                    data: Control::Offer(manifest).encode().unwrap(),
                })
                .encode(),
            )
            .unwrap();
        server
            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::FinishConfiguration(Empty)
        );

        if let Err(error) = thread.join().unwrap() {
            panic!("configuration failed: {}", error.text);
        }
        let epoch = payloads.epoch().unwrap();
        assert!(!epoch.peer.silent());
        assert_eq!(
            epoch
                .peer
                .can_send(Phase::Play, &mod_api::PayloadId("test:mod_payload".into())),
            Ok(())
        );
        drop(shared_writer);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn configuration_keeps_mod_lists_private_until_the_server_identifies_as_horizon() {
        // Each brand's configuration completes and reinstalls the
        // process-global synced looks: keep it out of the looks tests.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        #[derive(Clone, Copy)]
        enum ModListReply {
            Ignored,
            Echo,
            Incompatible,
        }
        for (case, server_brand, expected_mods, mod_list_reply, matching_mods) in [
            ("vanilla", "vanilla", false, ModListReply::Ignored, false),
            (
                "vanilla-velocity",
                "vanilla (Velocity)",
                false,
                ModListReply::Ignored,
                false,
            ),
            (
                "horizon-custom",
                "horizon (custom)",
                false,
                ModListReply::Ignored,
                false,
            ),
            (
                "horizon-proxy",
                "horizon (Proxy)",
                false,
                ModListReply::Ignored,
                false,
            ),
            ("horizon", "horizon", true, ModListReply::Echo, true),
            (
                "horizon-velocity",
                "horizon (Velocity)",
                true,
                ModListReply::Echo,
                true,
            ),
            (
                "horizon-no-reply",
                "horizon",
                true,
                ModListReply::Ignored,
                false,
            ),
            (
                "horizon-incompatible",
                "horizon",
                true,
                ModListReply::Incompatible,
                false,
            ),
        ] {
            let (root, data) = empty_item_data(&format!("mod-list-{case}"));
            let (client, server) = horizon_protocol::connection::Pipe::pair();
            let (mut reader, writer) = Connection::local(client).split();
            reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            // configure queues its final ACK asynchronously. Keep its writer alive
            // until the peer has received that ACK, just as the real connection
            // retains it for play; dropping the last owner closes the pipe.
            let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
            let client_writer = shared_writer.clone();
            let thread = std::thread::spawn(move || {
                let (send, _events) = event_channel();
                configure(
                    &mut reader,
                    &client_writer,
                    &Arc::new(AtomicBool::new(true)),
                    &Language::new(),
                    &send,
                    &Cookies::default(),
                    &data,
                    &crate::raw_payloads::Transport::empty(),
                    true,
                )
            });
            let mut server = Connection::local(server);
            server
                .reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            // A payload alone must not solicit private identities.
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: horizon_protocol::mod_list::CHANNEL.into(),
                        data: horizon_protocol::mod_list::encode(&[]),
                    })
                    .encode(),
                )
                .unwrap();
            server
                .send(&cfg::Clientbound::Ping(cfg::Ping { id: 17 }).encode())
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::Pong(cfg::Ping { id: 17 }),
                "an unidentified server received a mod announcement"
            );
            let mut brand = horizon_protocol::buf::Writer::new();
            brand.string(server_brand);
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: "minecraft:brand".into(),
                        data: brand.data,
                    })
                    .encode(),
                )
                .unwrap();
            if expected_mods {
                server
                    .send(
                        &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: CHANNEL.into(),
                            data: Control::Query.encode().unwrap(),
                        })
                        .encode(),
                    )
                    .unwrap();
            }
            server
                .send(
                    &cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap();
            let mut declared_mods = false;
            let mut saw_offer = false;
            loop {
                let (id, body) = server.recv().unwrap();
                match cfg::Serverbound::decode(id, &body).unwrap() {
                    cfg::Serverbound::CustomPayload(p)
                        if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                    {
                        if Control::decode(&p.data).unwrap() == Control::Query {
                            server
                                .send(
                                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                                        channel: CHANNEL.into(),
                                        data: Control::Offer(Manifest::default()).encode().unwrap(),
                                    })
                                    .encode(),
                                )
                                .unwrap();
                        } else {
                            saw_offer = true;
                        }
                    }
                    cfg::Serverbound::CustomPayload(p)
                        if p.channel == horizon_protocol::mod_list::CHANNEL =>
                    {
                        declared_mods = true;
                        let reply = match mod_list_reply {
                            ModListReply::Ignored => None,
                            ModListReply::Echo => Some(p.data.clone()),
                            ModListReply::Incompatible => {
                                use horizon_protocol::mod_list::{Entry, Side};
                                let mut list = horizon_protocol::mod_list::local();
                                if let Some(first) = list.iter_mut().find(|e| e.side == Side::Both)
                                {
                                    first.version = if first.version == "incompatible" {
                                        "other".into()
                                    } else {
                                        "incompatible".into()
                                    };
                                } else {
                                    list.push(Entry {
                                        id: "incompatible".into(),
                                        version: "1".into(),
                                        side: Side::Both,
                                    });
                                }
                                Some(horizon_protocol::mod_list::encode(&list))
                            }
                        };
                        if let Some(data) = reply {
                            server
                                .send(
                                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                                        channel: p.channel,
                                        data,
                                    })
                                    .encode(),
                                )
                                .unwrap();
                        }
                    }
                    cfg::Serverbound::SelectKnownPacks(_) => break,
                    _ => {}
                }
            }
            assert_eq!(declared_mods, expected_mods, "{case}");
            assert_eq!(saw_offer, expected_mods, "{case}");
            server
                .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::FinishConfiguration(Empty)
            );
            let registries = thread
                .join()
                .unwrap()
                .unwrap_or_else(|reason| panic!("configuration failed: {}", reason.text));
            assert_eq!(registries.matching_mods, matching_mods, "{case}");
            drop(shared_writer);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_login_reason_repeating_its_argument_stays_bounded() {
        let pattern = "%1$s".repeat(16_000);
        let mut v = serde_json::json!({ "text": "A" });
        for _ in 0..3 {
            v = serde_json::json!({ "translate": "x.unknown", "fallback": pattern, "with": [v] });
        }
        let v = serde_json::json!({ "text": "", "extra": [v.clone(), v] });
        let text = json_text(&v, &Language::default());
        assert!(text.len() <= horizon_protocol::text::MAX_TEXT);
    }

    #[test]
    fn login_reason_joins_empty_root_text_with_nested_extra() {
        let raw = r#"{"text":"","extra":[{"text":"Server "},{"text":"restarting","extra":[{"text":"!"}]}]}"#;
        let reason = Reason::component(raw, &Language::default());
        assert_eq!(reason.text, "Server restarting!");
        assert_eq!(reason.key, None);
    }

    #[test]
    fn login_reason_supports_keybind_and_leaves_unresolved_selector_score_and_null_empty() {
        let mut lang = Language::default();
        lang.insert("key.jump".into(), "Space".into());
        let v = serde_json::json!({
            "text": "",
            "extra": [
                { "keybind": "key.jump" },
                " ",
                { "selector": "@p" },
                { "score": { "name": "Alex" } },
                null
            ]
        });
        assert_eq!(json_text(&v, &lang), "Space ");
    }

    #[test]
    fn login_reason_valid_empty_components_stay_blank() {
        assert_eq!(Reason::component(r#""""#, &Language::default()).text, "");
        assert_eq!(
            Reason::component(r#"{"text":""}"#, &Language::default()).text,
            ""
        );
        assert_eq!(
            Reason::component(r#"{"selector":"@p"}"#, &Language::default()).text,
            ""
        );
        assert_eq!(
            Reason::component(r#"{"score":{"name":"Alex"}}"#, &Language::default()).text,
            ""
        );
    }

    #[test]
    fn login_reason_array_component_preserves_translate_key() {
        let mut lang = Language::default();
        lang.insert(
            "multiplayer.disconnect.kicked".into(),
            "Kicked by an operator".into(),
        );
        let raw = r#"[{"translate":"multiplayer.disconnect.kicked"},{"text":": Maintenance"}]"#;
        let reason = Reason::component(raw, &lang);
        assert_eq!(reason.text, "Kicked by an operator: Maintenance");
        assert_eq!(reason.key.as_deref(), Some("multiplayer.disconnect.kicked"));
    }

    #[test]
    fn login_reason_deeply_nested_extra_stops_at_depth_limit() {
        let mut v = serde_json::json!({ "text": "deep" });
        for _ in 0..40 {
            v = serde_json::json!({ "text": "", "extra": [v] });
        }
        assert_eq!(json_text(&v, &Language::default()), "");
    }

    #[test]
    fn login_reason_empty_unknown_object_falls_back_to_raw_json() {
        let raw = r#"{"custom":"unexpected_kick_payload"}"#;
        let reason = Reason::component(raw, &Language::default());
        assert_eq!(reason.text, raw);
    }

    fn pack(namespace: &str, id: &str, version: &str) -> cfg::KnownPack {
        cfg::KnownPack {
            namespace: namespace.into(),
            id: id.into(),
            version: version.into(),
        }
    }

    #[test]
    fn the_client_knows_vanilla_core_pack_of_its_own_version_only() {
        let core = pack("minecraft", "core", horizon_protocol::GAME_VERSION);
        let offered = vec![
            core.clone(),
            pack(
                "minecraft",
                "trade_rebalance",
                horizon_protocol::GAME_VERSION,
            ),
            pack("example", "server_pack", "1"),
        ];
        assert_eq!(select_known_packs(offered), vec![core]);
        assert_eq!(
            select_known_packs(vec![pack("minecraft", "core", "1.21.11")]),
            vec![]
        );
        assert_eq!(select_known_packs(vec![]), vec![]);
    }

    /// #27794: an older server's entry the client can't read gives way to the client's own copy,
    /// in its place, unless there is no better copy or the registry must be the server's.
    #[test]
    fn an_unreadable_entry_gives_way_to_the_clients_own_copy() {
        use crate::lan::data::world::{Definitions, Refused};
        let root = tempfile::tempdir().unwrap();
        for (kind, json) in [
            (
                "timeline",
                r#"{"clock": "overworld", "period_ticks": 24000}"#,
            ),
            ("dimension_type", r#"{"min_y": 0}"#),
        ] {
            let dir = root.path().join("data/minecraft").join(kind);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("day.json"), json).unwrap();
        }
        let entry = |id: &str, data: Tag| cfg::RegistryEntry {
            id: id.into(),
            data: Some(data),
        };
        let clock = |clock: Tag| Tag::compound([("clock", clock)]);
        let overworld = || clock(Tag::String("minecraft:overworld".into()));
        // The unreadable timeline stands between two others.
        let sent = |broken: &str| {
            let mut registries = Dynamic::default();
            for (registry, entries) in [
                (
                    "world_clock",
                    vec![entry(
                        "minecraft:overworld",
                        Tag::Compound(Default::default()),
                    )],
                ),
                (
                    "timeline",
                    vec![
                        entry("limbo:first", overworld()),
                        entry(broken, clock(Tag::Int(7))),
                        entry("limbo:last", overworld()),
                    ],
                ),
                (
                    "dimension_type",
                    vec![entry("minecraft:day", Tag::Compound(Default::default()))],
                ),
            ] {
                registries.add(cfg::RegistryData {
                    registry: format!("minecraft:{registry}"),
                    entries,
                });
            }
            registries
        };
        let registries = sent("minecraft:day");
        let error = Definitions::received(&registries).err().unwrap();
        let (kind, fixed) = with_own_entry(&registries, &*error, root.path()).unwrap();
        assert_eq!(kind, "timeline");
        for (id, name) in ["limbo:first", "minecraft:day", "limbo:last"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(fixed.name("minecraft:timeline", id as i32), Some(name));
        }
        let timelines = Definitions::received(&fixed).unwrap().timelines;
        assert_eq!(timelines["minecraft:day"].period, Some(24000));
        assert_eq!(timelines["limbo:last"].period, None);

        // The client's own copy failing too, no copy at all, and a dimension type.
        assert!(with_own_entry(&fixed, &*error, root.path()).is_none());
        let registries = sent("limbo:day");
        let error = Definitions::received(&registries).err().unwrap();
        assert!(with_own_entry(&registries, &*error, root.path()).is_none());
        let refused = Refused::new("dimension_type", "minecraft:day", "unreadable");
        assert!(with_own_entry(&registries, &refused, root.path()).is_none());
    }

    #[test]
    fn a_known_entry_takes_its_data_from_the_clients_pack() {
        let root = std::env::temp_dir().join(format!("hz-known-entries-{}", std::process::id()));
        let dir = root.join("data/minecraft/damage_type");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("in_fire.json"),
            br#"{"message_id": "inFire", "exhaustion": 0.1, "scaling": "when_caused_by_living_non_player"}"#,
        )
        .unwrap();
        let sent = Tag::compound(vec![(
            "message_id",
            Tag::String(JavaString::from("custom")),
        )]);
        let mut r = cfg::RegistryData {
            registry: "minecraft:damage_type".into(),
            entries: vec![
                cfg::RegistryEntry {
                    id: "minecraft:in_fire".into(),
                    data: None,
                },
                cfg::RegistryEntry {
                    id: "minecraft:custom".into(),
                    data: Some(sent.clone()),
                },
                cfg::RegistryEntry {
                    id: "minecraft:missing".into(),
                    data: None,
                },
            ],
        };
        fill_known_entries(&mut r, &root);
        std::fs::remove_dir_all(&root).unwrap();
        let Some(Tag::Compound(filled)) = &r.entries[0].data else {
            panic!("in_fire was not filled: {:?}", r.entries[0].data);
        };
        assert_eq!(
            filled.get(&JavaString::from("message_id")),
            Some(&Tag::String(JavaString::from("inFire")))
        );
        // Data the server sent stays; an entry the client has no file for stays empty.
        assert_eq!(r.entries[1].data, Some(sent));
        assert_eq!(r.entries[2].data, None);
    }

    #[test]
    fn a_velocity_suffix_is_still_a_horizon_server() {
        assert!(horizon_server_brand("horizon"));
        assert!(horizon_server_brand("horizon (Velocity)"));
        assert!(!horizon_server_brand("horizon (custom)"));
        assert!(!horizon_server_brand("horizon (Proxy)"));
        assert!(!horizon_server_brand("vanilla"));
        assert!(!horizon_server_brand("horizonx"));
        assert!(!horizon_server_brand("horizon("));
        assert!(!horizon_server_brand(""));
    }

    /// Launchers find the last server joined in `latest.log` by vanilla's line.
    #[test]
    fn the_connecting_line_is_vanillas() {
        let line = |address: &str| {
            let (host, port) = horizon_protocol::servers::parse_address(address).unwrap();
            connecting_line(&host, port)
        };
        assert_eq!(
            line("play.example.net"),
            "Connecting to play.example.net, 25565"
        );
        assert_eq!(
            line("play.example.net:25577"),
            "Connecting to play.example.net, 25577"
        );
        assert_eq!(line("[::1]:25566"), "Connecting to ::1, 25566");
    }

    #[test]
    #[ignore = "daily"]
    fn direct_login_preserves_hostname_and_negotiates_brand() {
        let (root, data) = empty_item_data("brand");
        for (server_brand, expects_offer) in [
            (b"\x07vanilla".as_slice(), false),
            (b"\x12vanilla (Velocity)", false),
            (b"\x07horizon", true),
            (b"\x12horizon (Velocity)", true),
            (b"\x05Paper", false),
            (b"\xff", false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let session = Session::connect(
                &format!("localhost:{port}"),
                "Probe",
                None,
                cfg::ClientInformation::new(8),
                Arc::new(Language::new()),
                Arc::clone(&data),
            );
            let (mut server, packet) = accept_login(&listener, Duration::from_secs(5));
            assert_eq!((packet.host.as_str(), packet.port), ("localhost", port));
            finish_login(&mut server);
            // handleLoginFinished: the brand, then vanilla's mod list, then the information.
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: b"\x07vanilla".to_vec(),
                })
            );
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: horizon_protocol::mod_list::VANILLA_CHANNEL.into(),
                    data: vec![0],
                })
            );
            let (id, body) = server.recv().unwrap();
            assert!(matches!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::ClientInformation(_)
            ));
            server
                .send(
                    &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: "minecraft:brand".into(),
                        data: server_brand.to_vec(),
                    })
                    .encode(),
                )
                .unwrap();
            if server_brand == b"\xff" {
                // A registered brand uses its own string codec: malformed
                // bytes fail the session rather than continuing negotiation.
                assert!(server.recv().unwrap_err().is_end_of_stream());
                drop(server);
                drop(session);
                continue;
            }
            if expects_offer {
                server
                    .send(
                        &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: CHANNEL.into(),
                            data: Control::Query.encode().unwrap(),
                        })
                        .encode(),
                    )
                    .unwrap();
            }
            server
                .send(
                    &cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] })
                        .encode(),
                )
                .unwrap();
            if expects_offer {
                let (id, body) = server.recv().unwrap();
                assert_eq!(
                    cfg::Serverbound::decode(id, &body).unwrap(),
                    cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::build_mismatch::CHANNEL.into(),
                        data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
                    })
                );
                let (id, body) = server.recv().unwrap();
                assert_eq!(
                    cfg::Serverbound::decode(id, &body).unwrap(),
                    cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data: Control::Query.encode().unwrap(),
                    })
                );
                server
                    .send(
                        &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: CHANNEL.into(),
                            data: Control::Offer(Manifest::default()).encode().unwrap(),
                        })
                        .encode(),
                    )
                    .unwrap();
                let (id, body) = server.recv().unwrap();
                assert_eq!(
                    cfg::Serverbound::decode(id, &body).unwrap(),
                    cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: "minecraft:brand".into(),
                        data: b"\x07horizon".to_vec(),
                    })
                );
            }
            // Wait for the pack reply without pinning unrelated extension payloads.
            // The negotiated brand must not be announced a second time.
            let mut saw_protocol_offer = false;
            loop {
                let (id, body) = server.recv().unwrap();
                match cfg::Serverbound::decode(id, &body).unwrap() {
                    cfg::Serverbound::SelectKnownPacks(_) => break,
                    cfg::Serverbound::CustomPayload(p) => {
                        assert_ne!(p.channel, "minecraft:brand");
                        if p.channel == horizon_protocol::payload_negotiation::CHANNEL {
                            // A client with no mods offers the engine's declarations.
                            let local = crate::raw_payloads::Local::capture(
                                crate::raw_payloads::Side::Client,
                            )
                            .unwrap();
                            assert!(!local.has_mod_declarations());
                            assert_eq!(
                                Control::decode(&p.data).unwrap(),
                                Control::Offer(local.manifest.clone())
                            );
                            assert!(!saw_protocol_offer, "duplicate protocol offer");
                            saw_protocol_offer = true;
                        }
                    }
                    packet => panic!("unexpected configuration reply: {packet:?}"),
                }
            }
            assert_eq!(saw_protocol_offer, expects_offer, "{server_brand:?}");
            drop(server);
            drop(session);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_ping_request_is_the_1_6_ping_host_packet() {
        let bytes = legacy_ping_request("a.b", 25565);
        assert_eq!(&bytes[..3], &[254, 1, 250]);
        // "MC|PingHost": 11 chars.
        assert_eq!(&bytes[3..5], &[0, 11]);
        let after = 5 + 22;
        // payload: 127, string (2 + 6 bytes), port.
        assert_eq!(&bytes[after..after + 2], &[0, 1 + 2 + 6 + 4]);
        assert_eq!(bytes[after + 2], 127);
        assert_eq!(&bytes[after + 3..after + 5], &[0, 3]);
        assert_eq!(&bytes[bytes.len() - 4..], &25565i32.to_be_bytes());
    }

    #[test]
    fn legacy_status_is_split_on_nul_after_the_section_one_marker() {
        let status =
            parse_legacy_status("\u{a7}1\x00127\x001.6.4\x00A \u{a7}aserver\x003\x0020").unwrap();
        assert_eq!(
            status,
            LegacyStatus {
                protocol: 127,
                version: "1.6.4".into(),
                motd: "A \u{a7}aserver".into(),
                players: 3,
                max_players: 20,
            }
        );
        // Unparsable counts are -1, a wrong marker is no status.
        let status = parse_legacy_status("\u{a7}1\x00x\x00v\x00m\x00?\x00?").unwrap();
        assert_eq!(
            (status.protocol, status.players, status.max_players),
            (0, -1, -1)
        );
        assert!(parse_legacy_status("kick\x00127\x00v\x00m\x001\x002").is_none());
    }

    /// The en_us text of the disconnect reasons.
    fn disconnect_language() -> Language {
        [
            ("disconnect.timeout", "Timed out"),
            ("disconnect.endOfStream", "End of stream"),
            ("disconnect.genericReason", "%s"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    }

    #[test]
    fn export_disconnect_uses_control_credit_when_gameplay_fills_the_budget() {
        let packet_charge = horizon_mod_runtime::byte_channel::message_overhead::<Event>() + 1;
        let (send, events) = ingress::channel(packet_charge, |_: &Event| 1).unwrap();
        send.send(Event::Packet(Box::new(play::Clientbound::Unknown(
            1,
            Vec::new(),
        ))))
        .unwrap();
        let held = events.try_recv_owned().unwrap();
        assert_eq!(events.stats().reserved_bytes, packet_charge);

        let reader = std::thread::spawn(move || {
            publish_disconnect(&send, Reason::plain("test close"), true);
        });
        let disconnect = events.recv_timeout_owned(Duration::from_secs(1));
        drop(held);
        reader.join().unwrap();
        assert!(matches!(
            disconnect.unwrap().into_parts().0,
            Event::Disconnected { reason, from_server: true, .. } if reason == "test close"
        ));
    }

    #[test]
    #[ignore = "daily"]
    fn a_server_that_stops_answering_times_out() {
        // The server accepts and then sends nothing, like a frozen server
        // or a network gone without a reset.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| stream));
        let (c, _, _) = connect_tcp("127.0.0.1", port, true, Duration::from_millis(300)).unwrap();
        let _server = held.join().unwrap().unwrap();
        let (mut reader, writer) = c.split();
        let (root, data) = empty_item_data("timeout");
        let (done, result) = channel();
        std::thread::spawn(move || {
            let (send, _events) = event_channel();
            let _ = done.send(receive_play(
                &mut reader,
                &Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap()))),
                &Arc::new(AtomicBool::new(false)),
                &Arc::new(AtomicU64::new(0)),
                &disconnect_language(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &Arc::new(Mutex::new(None)),
                &crate::raw_payloads::Transport::empty(),
            ));
        });
        let ended = result
            .recv_timeout(Duration::from_secs(10))
            .expect("the connection never timed out");
        assert_eq!(
            ended.map(|r| r.text).map_err(|r| r.text),
            Err("Timed out".to_owned())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The screen's styled component reads as the logged reason does: a number argument
    /// stays a number, and a mixed list's wrapped string is not dropped.
    #[test]
    fn a_styled_disconnect_reason_reads_as_the_plain_one() {
        let text = |s: &str| Tag::String(s.into());
        let tag = Tag::compound([
            ("translate", text("test.wait")),
            ("fallback", text("Wait %s seconds")),
            ("with", Tag::List(vec![Tag::Byte(5)])),
            (
                "extra",
                Tag::List(vec![Tag::compound([("", text(", Alex"))])]),
            ),
        ]);
        let reason = Reason::tag(&tag, &Language::default());
        let json = reason.server_component.unwrap();
        let shown =
            crate::text::Text::from(serde_json::from_str::<serde_json::Value>(&json).unwrap());
        assert_eq!(shown.plain(), "Wait 5 seconds, Alex");
        assert_eq!(reason.text, shown.plain());
    }

    #[test]
    fn lost_connections_read_like_vanillas_disconnect_reasons() {
        let lang = disconnect_language();
        let lost = |e| connection_lost(e, &lang).text;
        assert_eq!(lost(horizon_protocol::Error::timed_out()), "Timed out");
        assert_eq!(
            lost(horizon_protocol::Error::end_of_stream()),
            "End of stream"
        );
        assert_eq!(
            lost(horizon_protocol::Error::new("Bad VarInt")),
            "Internal Exception: Bad VarInt"
        );
        // createDisconnectionInfo: only the exception leaves a report (#20925).
        let exception = |e| connection_lost(e, &lang).exception;
        assert_eq!(exception(horizon_protocol::Error::timed_out()), None);
        assert_eq!(exception(horizon_protocol::Error::end_of_stream()), None);
        assert_eq!(
            exception(horizon_protocol::Error::new("Bad VarInt")).as_deref(),
            Some("Bad VarInt")
        );
    }

    #[test]
    fn an_address_with_no_host_reads_unknown_host_in_the_players_language() {
        let mut lang = disconnect_language();
        lang.insert("disconnect.unknownHost".into(), "Hôte inconnu".into());
        let unknown = horizon_protocol::Error::unknown_host(
            "mc.example.invalid",
            Some(&"Name or service not known"),
        );
        let reason = connect_failed(&unknown, &lang);
        assert_eq!(reason.text, "Hôte inconnu");
        assert_eq!(reason.key.as_deref(), Some("disconnect.unknownHost"));
        let refused = horizon_protocol::Error::new("Connection refused: os error 111");
        let reason = connect_failed(&refused, &lang);
        assert_eq!(reason.text, "Connection refused: os error 111");
        assert_eq!(reason.key, None);
    }

    /// arismoko/horizon#3716: a client asked about viewed levels answers in configuration, before its
    /// acknowledgement, that it views two levels besides its own.
    #[test]
    fn configuration_answers_the_viewed_levels_query_with_its_cap() {
        // Configuration completes and reinstalls the process-global synced
        // looks: keep it out of the looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let (root, data) = empty_item_data("viewed-levels");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let client_writer = writer.clone();
        let thread = std::thread::spawn(move || {
            let (send, _events) = event_channel();
            configure(
                &mut reader,
                &client_writer,
                &Arc::new(AtomicBool::new(true)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &crate::raw_payloads::Transport::empty(),
                true,
            )
        });
        let mut server = Connection::local(server);
        for packet in [
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: "horizon:levels".into(),
                data: horizon_protocol::viewed_levels::query(),
            }),
            cfg::Clientbound::FinishConfiguration(Empty),
        ] {
            server.send(&packet.encode()).unwrap();
        }
        for expected in [
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "horizon:levels".into(),
                data: horizon_protocol::viewed_levels::answer(2),
            }),
            cfg::Serverbound::FinishConfiguration(Empty),
        ] {
            let (id, body) = server.recv().unwrap();
            assert_eq!(cfg::Serverbound::decode(id, &body).unwrap(), expected);
        }
        assert!(thread.join().unwrap().is_ok());
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// arismoko/horizon#3384: a client asked which `horizon:menu_extra` layout it reads answers its revision
    /// in configuration, and keeps it for play (a server that never asked serves the legacy layout).
    #[test]
    fn configuration_answers_the_menu_extra_revision_query() {
        // Configuration completes and reinstalls the process-global synced
        // looks: keep it out of the looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let (root, data) = empty_item_data("menu-extra-revision");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let client_writer = writer.clone();
        let thread = std::thread::spawn(move || {
            let (send, _events) = event_channel();
            configure(
                &mut reader,
                &client_writer,
                &Arc::new(AtomicBool::new(true)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &crate::raw_payloads::Transport::empty(),
                true,
            )
        });
        let mut server = Connection::local(server);
        for packet in [
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: "horizon:menu_extra".into(),
                data: horizon_protocol::menu_extra::query(),
            }),
            cfg::Clientbound::FinishConfiguration(Empty),
        ] {
            server.send(&packet.encode()).unwrap();
        }
        for expected in [
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "horizon:menu_extra".into(),
                data: horizon_protocol::menu_extra::answer(),
            }),
            cfg::Serverbound::FinishConfiguration(Empty),
        ] {
            let (id, body) = server.recv().unwrap();
            assert_eq!(cfg::Serverbound::decode(id, &body).unwrap(), expected);
        }
        // A failure reads as 0 and fails the assertion below.
        let revision = thread
            .join()
            .unwrap()
            .map(|registries| registries.menu_extra_revision)
            .unwrap_or(0);
        drop(writer);
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(revision, horizon_protocol::menu_extra::REVISION);
    }

    #[test]
    fn configuration_answers_the_content_identity_challenge() {
        // Configuration completes and reinstalls the process-global synced
        // looks: keep it out of the looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        let root =
            std::env::temp_dir().join(format!("horizon-content-identity-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("facts.json"),
            br#"{"states":[["minecraft:stone",false,false,"Block{minecraft:stone}",{"id":"minecraft:stone"}]]}"#,
        )
        .unwrap();
        std::fs::write(root.join("items.json"), "{}").unwrap();
        let data = crate::test_resources::item_data(&root, DataLoadOrigin::ClientPreload).unwrap();
        let expected = crate::content_identity::identity(&root, data.defaults()).unwrap();
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        // Keep the connection owner alive until the peer receives the queued
        // finish ACK, as a real Session does when configure returns to play.
        let client_writer = writer.clone();
        let thread = std::thread::spawn(move || {
            let (send, _events) = event_channel();
            configure(
                &mut reader,
                &client_writer,
                &Arc::new(AtomicBool::new(true)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &data,
                &crate::raw_payloads::Transport::empty(),
                true,
            )
        });
        let mut server = Connection::local(server);
        server
            .send(
                &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: crate::content_identity::CHANNEL.into(),
                    data: vec![],
                })
                .encode(),
            )
            .unwrap();
        server
            .send(&cfg::Clientbound::Ping(cfg::Ping { id: 17 }).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::content_identity::CHANNEL.into(),
                data: expected.to_vec(),
            })
        );
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::Pong(cfg::Ping { id: 17 })
        );
        server
            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::FinishConfiguration(Empty)
        );
        assert!(thread.join().unwrap().is_ok());
        drop(writer);
        std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("horizon-content-identity-{}", std::process::id())),
        )
        .unwrap();
    }

    #[test]
    fn disconnect_and_drop_do_not_wait_for_a_stalled_reader() {
        // A reader can remain stalled after Windows socket shutdown. It must
        // not delay either an explicit leave or Session's Drop on the UI thread.
        for explicit_disconnect in [true, false] {
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            let (_reader, writer) = Connection::local(client).split();
            let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
            let (_send, events) = event_channel();
            let (release, stalled) = channel();
            let (finished, completed) = channel();
            let thread = std::thread::spawn(move || {
                let _ = stalled.recv_timeout(std::time::Duration::from_secs(3));
                let _ = finished.send(());
            });
            let mut session = Session {
                events,
                payload_events: event_channel().0,
                payloads: crate::raw_payloads::Transport::empty(),
                writer: writer.clone(),
                configuring: Arc::new(AtomicBool::new(false)),
                play_epoch: Arc::new(AtomicU64::new(0)),
                client_play_epoch: Arc::new(AtomicU64::new(0)),
                thread: Some(thread),
                address: "local".into(),
                name: "TestPlayer".into(),
                counters: Arc::new(Mutex::new(None)),
                cookies: Cookies::default(),
                debug: false,
                far: Arc::default(),
                recorder: Arc::new(Mutex::new(None)),
                serial: next_serial(),
                reached: Arc::default(),
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            let started = std::time::Instant::now();
            if explicit_disconnect {
                session.disconnect();
                session.disconnect(); // Repeated cleanup is harmless.
            }
            drop(session);
            let elapsed = started.elapsed();
            let reader_still_pending = completed.try_recv().is_err();
            // Always release the synthetic reader before asserting, even if
            // a future regression restores the blocking join.
            let _ = release.send(());
            if reader_still_pending {
                completed
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .unwrap();
            }
            assert!(
                writer.lock().unwrap().is_none(),
                "connection was not closed"
            );
            assert!(
                reader_still_pending,
                "disconnect waited for the stalled reader"
            );
            assert!(
                elapsed < std::time::Duration::from_secs(1),
                "disconnect took {elapsed:?}"
            );
        }
    }

    #[test]
    fn export_fences_order_local_play_traffic_in_both_directions() {
        // The session completes configuration against the LAN server and
        // reinstalls the process-global synced looks: keep it out of the
        // looks tests' assertions.
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        use crate::lan::{Lan, NetConfig, NetEvent, data::SyncData};
        use horizon_protocol::packets::play::{Clientbound as C, Serverbound as S};
        use std::time::Instant;

        let (root, data) = empty_item_data("export-fence");
        let lan = Lan::start_with(
            Arc::new(SyncData::empty()),
            NetConfig {
                singleplayer_profile: Some(("Owner".into(), offline_uuid("Owner"))),
                announce: false,
                listen: false,
                ..NetConfig::loopback(0, "Export".into(), 2)
            },
        )
        .unwrap();
        let session = Session::connect_local(
            lan.connect_local().unwrap(),
            "Owner",
            None,
            cfg::ClientInformation::new(2),
            Arc::new(Language::new()),
            data,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let joined = loop {
            if let Some(joined) =
                lan.poll()
                    .into_iter()
                    .find_map(|receipt| match receipt.into_parts().0 {
                        NetEvent::Joined(joined) => Some(joined),
                        _ => None,
                    })
            {
                break joined;
            }
            assert!(Instant::now() < deadline, "local fixture did not join");
            std::thread::yield_now();
        };
        let receive = || loop {
            if let Ok(receipt) = session.events.recv_timeout_owned(Duration::from_secs(2)) {
                match receipt.into_parts().0 {
                    Event::Packet(packet) => break *packet,
                    Event::Disconnected { reason, .. } => panic!("{reason}"),
                    _ => {}
                }
            } else {
                panic!("local play packet did not arrive");
            }
        };

        let movement = S::MovePlayerPos(play::MovePlayerPos {
            x: 4.0,
            y: 65.0,
            z: 7.0,
            flags: 1,
        });
        let input_fence = 43_u64.to_be_bytes().to_vec();
        session.send(movement.clone());
        session.send(S::Unknown(EXPORT_FENCE, input_fence.clone()));
        assert_eq!(receive(), C::Unknown(EXPORT_FENCE, input_fence));
        assert!(lan.poll().into_iter().any(|receipt| matches!(
            receipt.into_parts().0, NetEvent::Packet(conn, packet, _)
                if conn == joined.conn && *packet == movement
        )));

        let time = C::SetTime(play::SetTime {
            game_time: 121,
            clocks: Vec::new(),
        });
        let output_fence = C::Unknown(EXPORT_FENCE, 44_u64.to_be_bytes().to_vec());
        joined.sender.send(time.encode());
        joined.sender.send(output_fence.encode());
        assert_eq!(receive(), time);
        assert_eq!(receive(), output_fence);

        drop(session);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pings_wait_behind_teleports_but_keepalives_do_not_wait_for_the_game() {
        let (root, data) = empty_item_data("pings");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let (send, events) = event_channel();
        let thread_writer = writer.clone();
        let thread = std::thread::spawn(move || {
            receive_play(
                &mut reader,
                &thread_writer,
                &Arc::new(AtomicBool::new(false)),
                &Arc::new(AtomicU64::new(0)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &Arc::new(Mutex::new(None)),
                &crate::raw_payloads::Transport::empty(),
            )
        });
        let mut server = Connection::local(server);
        let teleport = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: 42,
            position: [10.0, 64.0, 10.0],
            delta: [0.0; 3],
            yaw: 90.0,
            pitch: 0.0,
            relatives: 0,
        });
        server.send(&teleport.encode()).unwrap();
        server
            .send(&play::Clientbound::Ping(cfg::Ping { id: 7 }).encode())
            .unwrap();
        // A reply to this proves the receive loop has passed the ping. The
        // old implementation instead replies with Pong before this keepalive.
        server
            .send(&play::Clientbound::KeepAlive(cfg::KeepAlive { id: 9 }).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            play::Serverbound::decode(id, &body).unwrap(),
            play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
        );
        let timeout = Duration::from_secs(5);
        let (event, _teleport_credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
        assert!(matches!(event, Event::Packet(p) if *p == teleport));
        let (event, _ping_credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
        assert!(
            matches!(event, Event::Packet(p) if *p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// #18380: the play loop over a pipe, handing its packets to an incoming queue.
    struct PlayLoop {
        events: ingress::Consumer<Event>,
        /// The server's end, which gives up on a read after [`WAIT`].
        server: Connection,
        writer: Arc<Mutex<Option<QueuedWriter>>>,
        configuring: Arc<AtomicBool>,
        /// How the loop ended, once it has.
        ended: std::sync::mpsc::Receiver<Result<Reason, Reason>>,
        /// What `configuring` read on this loop's thread each time a reconfiguration's
        /// acknowledgement was about to be queued.
        phase_at_acknowledgement: std::sync::mpsc::Receiver<bool>,
        root: PathBuf,
    }

    /// How long a test waits for anything, so a missed wakeup fails instead of hanging.
    const WAIT: Duration = Duration::from_secs(5);

    impl PlayLoop {
        fn start(name: &str, budget: usize) -> Self {
            let (root, data) = empty_item_data(name);
            let (client, server) = horizon_protocol::connection::Pipe::pair();
            let (mut reader, writer) = Connection::local(client).split();
            let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
            let configuring = Arc::new(AtomicBool::new(false));
            let (send, events) = ingress::channel(budget, Event::ingress_charge).unwrap();
            let (thread_writer, thread_configuring) = (writer.clone(), configuring.clone());
            let (done, ended) = channel();
            let (probe, phase_at_acknowledgement) = channel();
            std::thread::spawn(move || {
                PHASE_PROBE.set(Some(probe));
                let _ = done.send(receive_play(
                    &mut reader,
                    &thread_writer,
                    &thread_configuring,
                    &Arc::new(AtomicU64::new(0)),
                    &Language::new(),
                    &send,
                    &Cookies::default(),
                    &crate::lod_net::Inbox::default(),
                    &data,
                    &Arc::new(Mutex::new(None)),
                    &crate::raw_payloads::Transport::empty(),
                ));
            });
            let server = Connection::local(server);
            server.reader.set_read_timeout(Some(WAIT)).unwrap();
            Self {
                events,
                server,
                writer,
                configuring,
                ended,
                phase_at_acknowledgement,
                root,
            }
        }
        fn send(&mut self, packet: play::Clientbound) {
            self.server.send(&packet.encode()).unwrap();
        }
        fn reply(&mut self) -> play::Serverbound {
            let (id, body) = self.server.recv().expect("no reply in time");
            play::Serverbound::decode(id, &body).unwrap()
        }
        fn configuration_reply(&mut self) -> cfg::Serverbound {
            let (id, body) = self.server.recv().expect("no reply in time");
            cfg::Serverbound::decode(id, &body).unwrap()
        }
        fn running(&self) -> bool {
            matches!(
                self.ended.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            )
        }
        /// The reason the loop ended with, as its text and key: `Ok` from the server,
        /// `Err` from this side.
        fn end(self) -> Result<(String, Option<String>), (String, Option<String>)> {
            let ended = self.ended.recv_timeout(WAIT).expect("the loop never ended");
            std::fs::remove_dir_all(&self.root).unwrap();
            let parts = |reason: Reason| (reason.text, reason.key);
            ended.map(parts).map_err(parts)
        }
        fn shut(self) -> Result<(String, Option<String>), (String, Option<String>)> {
            if let Some(writer) = self.writer.lock().unwrap().take() {
                writer.shutdown();
            }
            self.end()
        }
    }

    thread_local! {
        /// Set only on a [`PlayLoop`]'s own thread: where it hears what `configuring`
        /// read as a reconfiguration's acknowledgement was about to be queued.
        static PHASE_PROBE: std::cell::RefCell<Option<std::sync::mpsc::Sender<bool>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Called under the writer lock, right before the acknowledgement is queued.
    pub(super) fn observe_phase_at_acknowledgement(configuring: &AtomicBool) {
        PHASE_PROBE.with_borrow(|probe| {
            if let Some(probe) = probe {
                let _ = probe.send(configuring.load(Ordering::Acquire));
            }
        });
    }

    fn ping(id: i32) -> play::Clientbound {
        play::Clientbound::Ping(cfg::Ping { id })
    }

    fn keepalive(id: i64) -> play::Clientbound {
        play::Clientbound::KeepAlive(cfg::KeepAlive { id })
    }

    /// The bytes one queued ping holds in the incoming queue.
    fn ping_charge() -> usize {
        Event::Packet(Box::new(ping(0))).ingress_charge()
            + horizon_mod_runtime::byte_channel::message_overhead::<Event>()
    }

    /// #18380: a game that stalls (a shader pack compiling) while a world's first view
    /// streams in fills its incoming queue. The connection waits for it instead of ending.
    #[test]
    fn a_full_incoming_queue_waits_for_a_slow_game_instead_of_disconnecting() {
        let mut play = PlayLoop::start("ingress-stall", 2 * ping_charge());
        for id in 0..20 {
            play.send(ping(id));
        }
        for id in 0..20 {
            let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
            assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
            // The game holds each packet's charge for a while, as its backlog does.
            std::thread::sleep(Duration::from_millis(10));
            drop(credit);
        }
        play.send(keepalive(9));
        assert_eq!(
            play.reply(),
            play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
        );
        assert!(play.running());
        assert!(play.shut().is_err());
    }

    /// #18380: what main dropped under pressure (a pack pop) is still dropped, not waited
    /// for, so keepalives behind it are answered while the game is stalled.
    #[test]
    fn a_full_queue_still_answers_keepalives_behind_a_best_effort_event() {
        let mut play = PlayLoop::start("ingress-best-effort", ping_charge());
        play.send(ping(1));
        play.send(play::Clientbound::ResourcePackPop(cfg::ResourcePackPop {
            id: None,
        }));
        play.send(keepalive(9));
        assert_eq!(
            play.reply(),
            play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
        );
        assert!(play.running());
        assert!(play.shut().is_err());
    }

    /// #25267: when the ingress queue is full and a gameplay packet waits for room,
    /// keepalives queued behind it are still answered promptly and packet order is kept.
    #[test]
    fn a_full_queue_still_answers_keepalives_behind_a_waiting_event() {
        let mut play = PlayLoop::start("ingress-keepalive-backpressure", ping_charge());
        play.send(ping(1));
        play.send(ping(2));
        play.send(ping(3));
        play.send(keepalive(9));
        assert_eq!(
            play.reply(),
            play::Serverbound::KeepAlive(cfg::KeepAlive { id: 9 })
        );
        assert!(play.running());
        for id in [1, 2, 3] {
            let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
            assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
            drop(credit);
        }
        assert!(play.shut().is_err());
    }

    /// #25270: an EOF seen during lookahead must not drop the waiting event or a
    /// server Disconnect queued before FIN.
    #[test]
    fn a_read_error_during_lookahead_drains_queued_events_and_disconnect_reason() {
        let mut play = PlayLoop::start("ingress-lookahead-eof", ping_charge());
        play.send(ping(1));
        play.send(ping(2));
        play.send(play::Clientbound::Disconnect(cfg::Disconnect {
            reason: Tag::String("bye".into()),
        }));
        // Give lookahead time to read Disconnect, then close the peer so the next
        // lookahead read hits EOF while ping(1) still holds the ingress budget.
        std::thread::sleep(Duration::from_millis(100));
        let (closed_client, _closed_server) = horizon_protocol::connection::Pipe::pair();
        drop(std::mem::replace(
            &mut play.server,
            Connection::local(closed_client),
        ));
        std::thread::sleep(Duration::from_millis(100));
        for id in [1, 2] {
            let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
            assert!(matches!(event, Event::Packet(p) if *p == ping(id)));
            drop(credit);
        }
        assert_eq!(play.end(), Ok(("bye".to_owned(), None)));
    }

    /// #18380: a reconfiguration turns the game's answers to configuration only once the
    /// acknowledgement is queued, or an answer to a play packet the game still holds
    /// reaches a server that reads it as play. And a stalled game doesn't hold up
    /// configuration: its keepalives are answered while the queue is still full.
    #[test]
    fn a_reconfiguration_is_acknowledged_first_and_answered_while_the_game_stalls() {
        let mut play = PlayLoop::start("ingress-reconfigure", ping_charge());
        play.send(ping(1));
        play.send(play::Clientbound::StartConfiguration(Empty));
        assert_eq!(
            play.reply(),
            play::Serverbound::ConfigurationAcknowledged(Empty)
        );
        // The acknowledgement is on the wire, so the probe before it has reported.
        let seen: Vec<bool> = play.phase_at_acknowledgement.try_iter().collect();
        assert_eq!(
            seen,
            [false],
            "configuring turned before the acknowledgement"
        );
        // The loop turns `configuring` after the acknowledgement is queued, so the
        // store can land just after the reply reaches this side: wait for it instead
        // of racing it (a loaded machine runs the two out of order).
        let deadline = std::time::Instant::now() + WAIT;
        while !play.configuring.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            play.configuring.load(Ordering::Acquire),
            "configuring never turned after the acknowledgement"
        );
        play.server
            .send(&cfg::Clientbound::ResetChat(Empty).encode())
            .unwrap();
        play.server
            .send(&cfg::Clientbound::KeepAlive(cfg::KeepAlive { id: 5 }).encode())
            .unwrap();
        assert_eq!(
            play.configuration_reply(),
            cfg::Serverbound::KeepAlive(cfg::KeepAlive { id: 5 })
        );
        assert!(play.running());
        let (event, credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
        assert!(matches!(event, Event::Packet(p) if *p == ping(1)));
        drop(credit);
        let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
        assert!(matches!(event, Event::Reconfiguring));
        assert!(play.shut().is_err());
    }

    /// #26733: behind a proxy, a server that never asked for the chunk cache must not write to
    /// the store of the one before it, whatever hash it names.
    #[test]
    fn a_server_that_does_not_ask_leaves_the_last_ones_chunks_alone() {
        use horizon_protocol::{
            chunk::{ChunkData, LightData},
            chunk_ref::{self, Message},
        };
        let _looks = crate::mobs::pack_variants::looks_test_guard();
        fn next(play: &mut PlayLoop) -> play::Clientbound {
            loop {
                let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
                if let Event::Packet(packet) = event {
                    return *packet;
                }
            }
        }
        /// Configured again, by a server that asks for `world`'s chunks or does not ask: the answer.
        fn configured(play: &mut PlayLoop, world: Option<u64>) -> Option<Vec<u32>> {
            play.send(play::Clientbound::StartConfiguration(Empty));
            assert_eq!(
                play.reply(),
                play::Serverbound::ConfigurationAcknowledged(Empty)
            );
            let held = world.map(|world| {
                let query = cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: chunk_ref::CHANNEL.into(),
                    data: chunk_ref::query(world),
                });
                play.server.send(&query.encode()).unwrap();
                match play.configuration_reply() {
                    cfg::Serverbound::CustomPayload(p) => chunk_ref::read_answer(&p.data).unwrap(),
                    other => panic!("{other:?}"),
                }
            });
            play.server
                .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
                .unwrap();
            assert_eq!(
                play.configuration_reply(),
                cfg::Serverbound::FinishConfiguration(Empty)
            );
            // Taken as the game takes them: the queue holds one `Reconfiguring` at a time.
            loop {
                let (event, _credit) = play.events.recv_timeout_owned(WAIT).unwrap().into_parts();
                if matches!(event, Event::Reconfigured(..)) {
                    return held;
                }
            }
        }
        let terrain = |byte: u8| {
            play::Clientbound::LevelChunkWithLight(play::LevelChunkWithLight {
                x: 3,
                z: -4,
                chunk: ChunkData {
                    heightmaps: Vec::new(),
                    buffer: vec![byte; 64],
                    block_entities: Vec::new(),
                },
                light: LightData {
                    sky_mask: Vec::new(),
                    block_mask: Vec::new(),
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky: Vec::new(),
                    block: Vec::new(),
                },
            })
        };
        let message = |m: Message| {
            play::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: chunk_ref::CHANNEL.into(),
                data: chunk_ref::encode(&m),
            })
        };
        let at = chunk_ref::Chunk {
            x: 3,
            z: -4,
            hash: 77,
        };
        // The payload after the one-byte packet id.
        let payload = terrain(1).encode()[1..].to_vec();
        let tags = chunk_ref::tags_range(&payload).unwrap();
        let digest = crate::chunk_store::digest(&payload[..tags.start], &payload[tags.end..]);
        let reference = message(Message::Reference(
            at,
            digest,
            payload[tags.clone()].to_vec(),
        ));

        let mut play = PlayLoop::start("chunk-cache-proxy", 1 << 24);
        assert_eq!(configured(&mut play, Some(5)), Some(Vec::new()));
        play.send(message(Message::Store(at, tags.clone())));
        play.send(terrain(1));
        assert_eq!(next(&mut play), terrain(1));
        play.send(reference.clone());
        assert_eq!(next(&mut play), terrain(1));

        // Another server of the proxy, with other terrain at the same place.
        configured(&mut play, None);
        play.send(message(Message::Store(at, tags)));
        play.send(terrain(2));
        assert_eq!(next(&mut play), terrain(2));

        // Back, once the closed store's writer has written the chunk.
        let deadline = std::time::Instant::now() + WAIT;
        while configured(&mut play, Some(5)) != Some(vec![77]) {
            assert!(std::time::Instant::now() < deadline, "never written");
            std::thread::sleep(Duration::from_millis(5));
        }
        play.send(reference);
        assert_eq!(next(&mut play), terrain(1));
        assert!(play.shut().is_err());
        let _ = std::fs::remove_dir_all(crate::chunk_store::root().unwrap());
    }

    /// #18380: waiting for room ends when the game drops its end, and a packet that could
    /// never fit is refused with that reason instead of a bare "Disconnected".
    #[test]
    fn a_waiting_connection_ends_on_a_closed_queue_or_a_packet_larger_than_it() {
        let mut play = PlayLoop::start("ingress-closed", ping_charge());
        play.send(ping(1));
        play.send(ping(2));
        std::thread::sleep(Duration::from_millis(200));
        assert!(play.running(), "the full queue ended the connection");
        drop(std::mem::replace(&mut play.events, event_channel().1));
        assert_eq!(play.end(), Err(("Disconnected".to_owned(), None)));

        let mut play = PlayLoop::start("ingress-oversize", ping_charge() - 1);
        play.send(ping(1));
        let Err((text, key)) = play.end() else {
            panic!("a packet larger than the queue was taken");
        };
        assert_eq!(
            key.as_deref(),
            Some("horizon.multiplayer.incoming_too_large")
        );
        // A permanent refusal: the next attempt would hit it again.
        assert!(!crate::reconnect::allowed(&text, key.as_deref(), false));
    }

    fn local_test_session(
        writer: horizon_protocol::connection::ConnWriter,
        events: ingress::Consumer<Event>,
        name: &str,
    ) -> Session {
        Session {
            events,
            payload_events: event_channel().0,
            payloads: crate::raw_payloads::Transport::empty(),
            writer: Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap()))),
            configuring: Arc::new(AtomicBool::new(false)),
            play_epoch: Arc::new(AtomicU64::new(0)),
            client_play_epoch: Arc::new(AtomicU64::new(0)),
            thread: None,
            address: "local".into(),
            name: name.into(),
            counters: Arc::new(Mutex::new(None)),
            cookies: Cookies::default(),
            debug: false,
            far: Arc::default(),
            recorder: Arc::new(Mutex::new(None)),
            serial: next_serial(),
            reached: Arc::default(),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    #[test]
    fn local_send_rejects_unknown_oversize_payload_before_writing() {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (_, writer) = Connection::local(client).split();
        let (_, events) = event_channel();
        let session = local_test_session(writer, events, "Player");
        let mut server = Connection::local(server);
        let payload = |size| {
            play::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "test:opaque".into(),
                data: vec![0x83; size],
            })
        };
        assert!(session.try_send(payload(32_767)));
        let (id, bytes) = server.recv().unwrap();
        assert_eq!(
            play::Serverbound::decode(id, &bytes).unwrap(),
            payload(32_767)
        );
        assert!(!session.try_send(payload(32_768)));
        session.send(play::Serverbound::ClientTickEnd(Empty));
        let (id, bytes) = server.recv().unwrap();
        assert_eq!(
            play::Serverbound::decode(id, &bytes).unwrap(),
            play::Serverbound::ClientTickEnd(Empty)
        );
    }

    #[test]
    fn a_closed_play_writer_refuses_packets_before_session_cleanup() {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        let (_, writer) = Connection::local(client).split();
        let (_, events) = event_channel();
        let session = local_test_session(writer, events, "Player");
        // A queue failure shuts down the writer before the reader removes it.
        session.writer.lock().unwrap().as_ref().unwrap().shutdown();
        assert!(!session.try_send(play::Serverbound::ClientTickEnd(Empty)));
    }

    #[test]
    fn play_packets_wait_out_a_reconfiguration() {
        let (root, data) = empty_item_data("reconfiguration");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let (send, events) = event_channel();
        let session = local_test_session(writer, events, "Player");
        let (thread_writer, thread_configuring, thread_play_epoch, thread_recorder) = (
            session.writer.clone(),
            session.configuring.clone(),
            session.play_epoch.clone(),
            session.recorder.clone(),
        );
        let thread = std::thread::spawn(move || {
            receive_play(
                &mut reader,
                &thread_writer,
                &thread_configuring,
                &thread_play_epoch,
                &Language::new(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &thread_recorder,
                &crate::raw_payloads::Transport::empty(),
            )
        });
        let mut server = Connection::local(server);
        let tick_end = play::Serverbound::ClientTickEnd(Empty);
        server
            .send(&play::Clientbound::StartConfiguration(Empty).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            play::Serverbound::decode(id, &body).unwrap(),
            play::Serverbound::ConfigurationAcknowledged(Empty)
        );
        // The game thread still ticks the old level: nothing of it goes out.
        session.send(tick_end.clone());
        session.accept_code_of_conduct();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::AcceptCodeOfConduct(Empty)
        );
        server
            .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        let (id, body) = server.recv().unwrap();
        assert_eq!(
            cfg::Serverbound::decode(id, &body).unwrap(),
            cfg::Serverbound::FinishConfiguration(Empty)
        );
        // Before the game thread processes Event::Reconfigured, stale-epoch sends are still dropped.
        // A delayed answer to the configuration screen must also stay off the wire.
        session.accept_code_of_conduct();
        session.send(tick_end.clone());
        let deadline = std::time::Instant::now() + WAIT;
        let mut reconfigured_epoch = None;
        while std::time::Instant::now() < deadline {
            for receipt in session.poll() {
                let (event, _credit) = receipt.into_parts();
                if let Event::Reconfigured(epoch, _) = event {
                    reconfigured_epoch = Some(epoch);
                }
            }
            if reconfigured_epoch.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        session.set_client_play_epoch(reconfigured_epoch.expect("expected Event::Reconfigured"));
        // Back in play with the new epoch acknowledged, the game's packets flow again.
        session.send(tick_end.clone());
        let (id, body) = server.recv().unwrap();
        assert_eq!(play::Serverbound::decode(id, &body).unwrap(), tick_end);
        drop(session);
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stored_cookies_are_capped_by_count_and_bytes() {
        let cookies = Cookies::default();
        for i in 0..MAX_COOKIES {
            store_cookie(&cookies, format!("proxy:k{i}"), vec![1]).unwrap();
        }
        assert!(store_cookie(&cookies, "proxy:extra".into(), vec![1]).is_err());
        assert_eq!(cookies.lock().unwrap().len(), MAX_COOKIES);
        // Replacing a kept key still works at the cap.
        store_cookie(&cookies, "proxy:k0".into(), vec![2, 3]).unwrap();

        let cookies = Cookies::default();
        assert!(store_cookie(&cookies, "proxy:big".into(), vec![0; MAX_COOKIE_BYTES]).is_err());
        assert!(cookies.lock().unwrap().is_empty());
    }

    #[test]
    fn play_answers_cookie_requests_from_stored_cookies_and_follows_transfers() {
        let (root, data) = empty_item_data("cookies");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let (send, events) = event_channel();
        let cookies = Cookies::default();
        let (thread_writer, thread_cookies) = (writer.clone(), cookies.clone());
        let thread = std::thread::spawn(move || {
            receive_play(
                &mut reader,
                &thread_writer,
                &Arc::new(AtomicBool::new(false)),
                &Arc::new(AtomicU64::new(0)),
                &Language::new(),
                &send,
                &thread_cookies,
                &crate::lod_net::Inbox::default(),
                &data,
                &Arc::new(Mutex::new(None)),
                &crate::raw_payloads::Transport::empty(),
            )
        });
        let mut server = Connection::local(server);
        let ask = |server: &mut Connection, key: &str| {
            let request = play::Clientbound::CookieRequest(cfg::CookieRequest { key: key.into() });
            server.send(&request.encode()).unwrap();
            let (id, body) = server.recv().unwrap();
            play::Serverbound::decode(id, &body).unwrap()
        };
        // handleRequestCookie answers an unknown key with no payload.
        assert_eq!(
            ask(&mut server, "proxy:session"),
            play::Serverbound::CookieResponse(cfg::CookieResponse {
                key: "proxy:session".into(),
                payload: None,
            })
        );
        let store = play::Clientbound::StoreCookie(cfg::StoreCookie {
            key: "proxy:session".into(),
            payload: vec![1, 2, 3],
        });
        server.send(&store.encode()).unwrap();
        assert_eq!(
            ask(&mut server, "proxy:session"),
            play::Serverbound::CookieResponse(cfg::CookieResponse {
                key: "proxy:session".into(),
                payload: Some(vec![1, 2, 3]),
            })
        );
        let transfer = play::Clientbound::Transfer(cfg::Transfer {
            host: "example.net".into(),
            port: 25566,
            properties: Vec::new(),
        });
        server.send(&transfer.encode()).unwrap();
        assert!(thread.join().unwrap().is_ok());
        let turn: Vec<_> = events
            .take_turn()
            .into_iter()
            .map(ingress::OwnedReceipt::into_parts)
            .collect();
        assert!(matches!(
            turn.last(),
            Some((Event::Transfer { host, port: 25566 }, _credit)) if host == "example.net"
        ));
        // The stored cookie stays for the next connection (TransferState).
        assert_eq!(
            cookies.lock().unwrap().get("proxy:session"),
            Some(&vec![1, 2, 3])
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn server_brand_payload_is_decoded_and_invalid_or_unrelated_payloads_are_ignored() {
        let (send, events) = event_channel();
        let mut writer = horizon_protocol::buf::Writer::new();
        writer.string("vanilla");
        let mut payload = cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: writer.data,
        };
        receive_brand(&payload, &send);
        let (event, _credit) = events.try_recv_owned().unwrap().into_parts();
        assert!(matches!(event, Event::Brand(brand) if brand == "vanilla"));
        payload.channel = "example:other".into();
        receive_brand(&payload, &send);
        assert!(events.try_recv_owned().is_err());
        payload.channel = "minecraft:brand".into();
        payload.data = vec![0xff];
        receive_brand(&payload, &send);
        assert!(events.try_recv_owned().is_err());
    }
    /// No account never joins; the signed-in rule is compared with the real
    /// client login listener by test_lan_auth_parity.py.
    #[test]
    #[ignore = "daily"]
    fn lan_login_continues_after_authentication_failure() {
        let (root, data) = empty_item_data("lan-auth");
        for lan in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let worker = std::thread::spawn(move || {
                // Generous: a debug build's key generation on a busy CI runner takes seconds. A pass
                // never waits for these.
                let (mut server, _) = accept_login(&listener, Duration::from_secs(60));
                server.recv().unwrap(); // profile
                let key = horizon_protocol::crypto::KeyExchange::generate().unwrap();
                let public_der = key.public_key_der();
                let salt = 42i64;
                server
                    .send(
                        &login::Clientbound::Key(login::Key {
                            salt,
                            server_id: "server".into(),
                            public_key: public_der.to_vec(),
                            should_authenticate: true,
                        })
                        .encode(),
                    )
                    .unwrap();
                let Ok((id, body)) = server.recv() else {
                    return false;
                };
                let login::Serverbound::Key(reply) = login::Serverbound::decode(id, &body).unwrap()
                else {
                    panic!("client did not send its key")
                };
                let client_key =
                    horizon_protocol::crypto::public_key_from_der(&reply.client_key).unwrap();
                let shared = key.agree(&client_key).unwrap();
                let session = horizon_protocol::crypto::SessionKeys::derive(
                    &shared,
                    horizon_protocol::crypto::SessionInfo {
                        protocol: horizon_protocol::PROTOCOL_VERSION,
                        salt,
                        authentication_requested: true,
                    },
                    horizon_protocol::crypto::Peer {
                        name: "server",
                        key_der: &public_der,
                    },
                    horizon_protocol::crypto::Peer {
                        name: "Tester",
                        key_der: &reply.client_key,
                    },
                );
                assert_eq!(session.integrity_digest(), reply.signature);
                server
                    .send(
                        &login::Clientbound::ApplyOptions(login::ApplyOptions {
                            options: horizon_protocol::crypto::OPTION_ENCRYPTION,
                        })
                        .encode(),
                    )
                    .unwrap();
                let (id, body) = server.recv().unwrap();
                assert!(matches!(
                    login::Serverbound::decode(id, &body).unwrap(),
                    login::Serverbound::OptionsApplied(_)
                ));
                let (inbound, outbound) = session.stream_keys(horizon_protocol::crypto::Side::A);
                let (server_to_client, client_to_server) = session.iv_pair();
                server.enable_encryption_keys(
                    (&inbound, &client_to_server),
                    (&outbound, &server_to_client),
                );
                server
                    .send(
                        &login::Clientbound::Disconnect(login::Disconnect {
                            reason_json: r#"{"text":"LAN fixture accepted"}"#.into(),
                        })
                        .encode(),
                    )
                    .unwrap();
                true
            });
            let address = format!("127.0.0.1:{port}");
            let connect = if lan {
                Session::connect_lan
            } else {
                Session::connect
            };
            // The session's language carries Horizon's bundled strings
            // (`load_language`), so the keyed refusal resolves.
            let lang: Language = [(
                "horizon.multiplayer.not_signed_in".to_owned(),
                NOT_SIGNED_IN.to_owned(),
            )]
            .into_iter()
            .collect();
            let session = connect(
                &address,
                "Tester",
                None,
                cfg::ClientInformation::new(8),
                Arc::new(lang),
                Arc::clone(&data),
            );
            let (reason, _credit) = loop {
                let (event, credit) = session
                    .events
                    .recv_timeout_owned(Duration::from_secs(60))
                    .unwrap()
                    .into_parts();
                if let Event::Disconnected { reason, .. } = event {
                    break (reason, credit);
                }
            };
            // Without an account nothing joins, LAN or not.
            let sent_key = worker.join().unwrap();
            assert!(!sent_key, "lan {lan}: joined without an account");
            assert_eq!(reason, NOT_SIGNED_IN);
            // A signed-in account whose join the session service rejects:
            // the case vanilla's listener is run with.
            let goes_on = continues_after_failed_join(lan, true);
            assert_eq!(goes_on, lan);
            println!(
                "lan_auth={}:{}:{}",
                if lan { "LAN" } else { "OTHER" },
                goes_on,
                !goes_on
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A recorder that keeps what reaches it, as (id, payload).
    #[derive(Clone, Default)]
    struct TestRecorder(Arc<Mutex<Vec<(i32, Vec<u8>)>>>);
    impl PacketRecorder for TestRecorder {
        fn is_active(&self) -> bool {
            true
        }
        fn received(&self, _packet: &play::Clientbound, id: i32, payload: &[u8]) {
            self.0.lock().unwrap().push((id, payload.to_vec()));
        }
        fn record_packet(&self, id: i32, payload: &[u8]) {
            self.0.lock().unwrap().push((id, payload.to_vec()));
        }
        fn status(&self) -> RecorderStatus {
            RecorderStatus {
                active: true,
                path: PathBuf::from("test.mcpr"),
                elapsed: Duration::ZERO,
                packet_count: self.0.lock().unwrap().len() as u64,
                bytes_written: 0,
                error: None,
            }
        }
        fn stop(self: Box<Self>) -> std::io::Result<PathBuf> {
            Ok(PathBuf::from("test.mcpr"))
        }
    }
    impl TestRecorder {
        fn decoded(&self) -> Vec<play::Clientbound> {
            let packets = self.0.lock().unwrap();
            packets
                .iter()
                .map(|(id, payload)| play::Clientbound::decode(*id, payload).unwrap())
                .collect()
        }
    }

    #[test]
    fn session_recorder_gets_the_play_packets_the_network_thread_receives() {
        let (root, data) = empty_item_data("studio_recording");
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let (send, events) = event_channel();
        let session = local_test_session(writer, events, "StudioTester");
        let recorder = TestRecorder::default();
        session.start_recording(recorder.clone(), |_| {});
        assert!(session.is_recording());

        let (thread_writer, thread_configuring, thread_play_epoch, thread_recorder) = (
            session.writer.clone(),
            session.configuring.clone(),
            session.play_epoch.clone(),
            session.recorder.clone(),
        );
        let thread = std::thread::spawn(move || {
            receive_play(
                &mut reader,
                &thread_writer,
                &thread_configuring,
                &thread_play_epoch,
                &Language::new(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &thread_recorder,
                &crate::raw_payloads::Transport::empty(),
            )
        });

        let mut server = Connection::local(server);
        let pos_pkt = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [100.0, 64.0, -200.0],
            delta: [0.0; 3],
            yaw: 45.0,
            pitch: 10.0,
            relatives: 0,
        });
        server.send(&pos_pkt.encode()).unwrap();
        // Disconnect ends receive_play's loop.
        let disc_pkt = play::Clientbound::Disconnect(cfg::Disconnect {
            reason: Tag::String("Replay tap test completed".into()),
        });
        server.send(&disc_pkt.encode()).unwrap();
        let _ = thread.join().unwrap();

        assert_eq!(
            session.stop_recording().unwrap().unwrap(),
            PathBuf::from("test.mcpr")
        );
        assert!(!session.is_recording());
        // The recorder is handed both; what a recording keeps is the recorder's choice.
        assert_eq!(recorder.decoded(), [pos_pkt, disc_pkt]);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A recorder whose archive is done when the test says so.
    struct SlowRecorder(std::sync::mpsc::Receiver<()>);
    impl PacketRecorder for SlowRecorder {
        fn is_active(&self) -> bool {
            true
        }
        fn received(&self, _packet: &play::Clientbound, _id: i32, _payload: &[u8]) {}
        fn record_packet(&self, _id: i32, _payload: &[u8]) {}
        fn status(&self) -> RecorderStatus {
            RecorderStatus {
                active: true,
                path: PathBuf::from("slow.mcpr"),
                elapsed: Duration::ZERO,
                packet_count: 0,
                bytes_written: 0,
                error: None,
            }
        }
        fn stop(self: Box<Self>) -> std::io::Result<PathBuf> {
            let _ = self.0.recv();
            Ok(PathBuf::from("slow.mcpr"))
        }
    }

    #[test]
    fn stopping_in_the_background_answers_before_the_archive_is_finished() {
        let session = Session::replay("StudioTester");
        assert!(session.stop_recording_in_background(|_| {}).is_none());
        let (release, archive_wait) = std::sync::mpsc::channel();
        let (finished, written) = std::sync::mpsc::channel();
        session.start_recording(SlowRecorder(archive_wait), |_| {});

        let status = session
            .stop_recording_in_background(move |result| finished.send(result).unwrap())
            .expect("a recording was running");
        // The call is back while the archive is still being written.
        assert_eq!(status.path, PathBuf::from("slow.mcpr"));
        assert!(!session.is_recording());
        assert!(
            written.try_recv().is_err(),
            "the archive is not finished yet"
        );

        release.send(()).unwrap();
        let path = written
            .recv_timeout(Duration::from_secs(30))
            .expect("the archive finishes in the background")
            .unwrap();
        assert_eq!(path, PathBuf::from("slow.mcpr"));
        assert!(session.stop_recording_in_background(|_| {}).is_none());
    }

    #[test]
    fn session_recorder_gets_the_packets_the_client_makes() {
        use horizon_protocol::entity_data::{Value, serializer};

        let session = Session::replay("StudioTester");
        session.record_clientbound(&play::Clientbound::SwingAnimation(play::SwingAnimation {
            id: 1,
            hand: 0,
            kind: 0,
            duration: 6,
        }));
        let recorder = TestRecorder::default();
        // What `initialize` writes comes first.
        let snapshot = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: 0,
            position: [12.5, 64.0, -88.5],
            delta: [0.0; 3],
            yaw: 90.0,
            pitch: 15.0,
            relatives: 0,
        });
        session.start_recording(recorder.clone(), |rec| {
            let encoded = snapshot.encode();
            let mut reader = horizon_protocol::buf::Reader::new(&encoded);
            let id = reader.varint().unwrap();
            rec.record_packet(id, reader.rest());
        });
        let swing_pkt = play::Clientbound::SwingAnimation(play::SwingAnimation {
            id: 42,
            hand: 0,
            kind: 1,
            duration: 6,
        });
        session.record_clientbound(&swing_pkt);
        let data_pkt = play::Clientbound::SetEntityData(play::SetEntityData {
            id: 42,
            values: vec![
                (0, serializer::BYTE, Value::Byte(0x02)),
                (6, serializer::POSE, Value::Id(5)),
            ],
        });
        session.record_clientbound(&data_pkt);
        assert_eq!(session.recorder_status().unwrap().packet_count, 3);
        session.stop_recording().unwrap().unwrap();
        // Nothing reaches a stopped recording.
        session.record_clientbound(&swing_pkt);

        assert_eq!(recorder.decoded(), [snapshot, swing_pkt, data_pkt]);
    }

    #[test]
    fn fill_known_entries_rejects_path_traversal_and_reads_valid_entries() {
        let temp_dir =
            std::env::temp_dir().join(format!("horizon-net-reg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let resources = temp_dir.join("res");
        let valid_dir = resources.join("data/minecraft/worldgen/biome");
        std::fs::create_dir_all(&valid_dir).unwrap();
        std::fs::write(
            valid_dir.join("plains.json"),
            br#"{"has_precipitation":true}"#,
        )
        .unwrap();
        std::fs::write(temp_dir.join("secret.json"), br#"{"leaked":true}"#).unwrap();

        let mut reg = cfg::RegistryData {
            registry: "minecraft:worldgen/biome".into(),
            entries: vec![
                cfg::RegistryEntry {
                    id: "minecraft:plains".into(),
                    data: None,
                },
                cfg::RegistryEntry {
                    id: "minecraft:../../../../secret".into(),
                    data: None,
                },
                cfg::RegistryEntry {
                    id: "..:plains".into(),
                    data: None,
                },
            ],
        };
        fill_known_entries(&mut reg, &resources);
        assert!(reg.entries[0].data.is_some());
        assert!(reg.entries[1].data.is_none());
        assert!(reg.entries[2].data.is_none());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    struct BundleReceiver {
        server: Connection,
        writer: Arc<Mutex<Option<QueuedWriter>>>,
        thread: std::thread::JoinHandle<Result<Reason, Reason>>,
    }

    fn bundle_receiver(
        data: Arc<ItemData>,
        send: ingress::Producer<Event>,
        payloads: Arc<crate::raw_payloads::Transport>,
    ) -> BundleReceiver {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let thread_writer = writer.clone();
        let thread = std::thread::spawn(move || {
            receive_play(
                &mut reader,
                &thread_writer,
                &Arc::new(AtomicBool::new(false)),
                &Arc::new(AtomicU64::new(0)),
                &Language::new(),
                &send,
                &Cookies::default(),
                &crate::lod_net::Inbox::default(),
                &data,
                &Arc::new(Mutex::new(None)),
                &payloads,
            )
        });
        BundleReceiver {
            server: Connection::local(server),
            writer,
            thread,
        }
    }

    /// A client behind a busy server has a full queue: a bundle arriving then
    /// waits for the game to drain it, it does not end the connection.
    #[test]
    fn a_bundle_waits_for_room_in_a_full_queue() {
        let (root, data) = empty_item_data("bundle-full-queue");
        let filler = Event::Packet(Box::new(play::Clientbound::Unknown(1, vec![0; 64 * 1024])));
        let capacity = filler.ingress_charge()
            + horizon_mod_runtime::byte_channel::message_overhead::<Event>();
        let (send, events) = event_channel_with_capacity(capacity);
        send.send(filler).unwrap();
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&delimiter).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(!thread.is_finished(), "a full queue ended the connection");
        drop(events.try_recv_owned().unwrap());
        let (event, _credit) = events
            .recv_timeout_owned(Duration::from_secs(5))
            .unwrap()
            .into_parts();
        assert!(matches!(event, Event::Bundle(bundle) if bundle.len() == 1));
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bundle_is_dispatched_only_when_its_closing_delimiter_arrives() {
        let (root, data) = empty_item_data("bundle");
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&ping(8).encode()).unwrap();
        // PacketBundlePacker holds the sub-packets until the closing delimiter.
        let timeout = Duration::from_millis(200);
        assert!(
            events.recv_timeout_owned(timeout).is_err(),
            "a bundled packet was handled before the bundle closed"
        );
        server.send(&delimiter).unwrap();
        let timeout = Duration::from_secs(5);
        let (event, _credit) = events.recv_timeout_owned(timeout).unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must be dispatched as one unit");
        };
        assert_eq!(bundle.len(), 2, "a bundle lost or gained a packet");
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        assert!(
            events.try_recv_owned().is_err(),
            "the bundle was split across publications"
        );
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bundle_carries_a_brand_event_in_packet_order() {
        let (root, data) = empty_item_data("bundle-brand");
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        let brand_payload = play::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand(),
        })
        .encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&brand_payload).unwrap();
        server.send(&ping(8).encode()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            events.take_turn().is_empty(),
            "a bundled brand was published before the bundle closed"
        );
        server.send(&delimiter).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let turn = events.take_turn();
        assert_eq!(turn.len(), 1, "the brand was published outside its bundle");
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must stay one polled unit");
        };
        assert_eq!(bundle.len(), 3, "the bundle lost or gained an event");
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::Brand(brand) if brand.as_str() == "vanilla"),
            "the brand is not in packet order inside the bundle"
        );
        assert!(
            matches!(&bundle[2], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        assert!(
            events.take_turn().is_empty(),
            "the brand was also published separately"
        );
        // A brand outside a bundle is still published directly.
        server.send(&brand_payload).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let turn = events.take_turn();
        assert_eq!(turn.len(), 1);
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        assert!(matches!(event, Event::Brand(brand) if brand == "vanilla"));
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_transfer_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
        let (root, data) = empty_item_data("bundle-transfer");
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer: _writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        let transfer = play::Clientbound::Transfer(cfg::Transfer {
            host: "example.net".into(),
            port: 25566,
            properties: Vec::new(),
        })
        .encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&ping(8).encode()).unwrap();
        server.send(&transfer).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(events.take_turn().is_empty(), "an open bundle was polled");
        server.send(&delimiter).unwrap();
        // The transfer is the terminal return. The events staged before it
        // in the closed bundle must already be published when it happens.
        assert!(thread.join().unwrap().is_ok());
        let turn = events.take_turn();
        assert_eq!(
            turn.len(),
            1,
            "the transfer dropped the staged events instead of publishing them"
        );
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must stay one polled unit");
        };
        assert_eq!(
            bundle.len(),
            3,
            "the staged events or the transfer were lost"
        );
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        assert!(
            matches!(&bundle[2], Event::Transfer { host, port: 25566 } if host == "example.net"),
            "the transfer is not after the events it closed"
        );
        assert!(
            events.take_turn().is_empty(),
            "the transfer was also published separately"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_disconnect_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
        let (root, data) = empty_item_data("bundle-disconnect");
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer: _writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        let disconnect = play::Clientbound::Disconnect(cfg::Disconnect {
            reason: Tag::compound([
                ("text", Tag::String("Closed by the server".into())),
                ("color", Tag::String("red".into())),
            ]),
        })
        .encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&ping(8).encode()).unwrap();
        server.send(&disconnect).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(events.take_turn().is_empty(), "an open bundle was polled");
        server.send(&delimiter).unwrap();
        // The disconnect is the terminal return. The events staged before it
        // in the closed bundle must already be published when it happens.
        let Ok(reason) = thread.join().unwrap() else {
            panic!("the server's disconnect was reported as an error");
        };
        assert_eq!(reason.text, "Closed by the server");
        let turn = events.take_turn();
        assert_eq!(
            turn.len(),
            1,
            "the disconnect dropped the staged events instead of publishing them"
        );
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must stay one polled unit");
        };
        assert_eq!(
            bundle.len(),
            3,
            "the staged events or the disconnect were lost"
        );
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        assert!(
            matches!(
                &bundle[2],
                Event::Disconnected {
                    reason,
                    key: None,
                    component: Some(component),
                    from_server: true,
                    ..
                } if reason == "Closed by the server"
                    && crate::text::Text::from(serde_json::from_str::<serde_json::Value>(component).unwrap())
                        .spans[0]
                        .style
                        .color
                        .is_some()
            ),
            "the disconnect is not after the events it closed"
        );
        assert!(
            events.take_turn().is_empty(),
            "the disconnect was also published separately"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_payload_error_inside_a_closed_bundle_publishes_the_events_staged_before_it() {
        let (root, data) = empty_item_data("bundle-payload-error");
        let (send, events) = event_channel();
        let BundleReceiver {
            mut server,
            writer: _writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        let ping = ping(7).encode();
        // The negotiation channel with nothing negotiated: classification
        // fails, which ends the connection.
        let unnegotiated = play::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: horizon_protocol::payload_negotiation::CHANNEL.into(),
            data: vec![0],
        })
        .encode();
        server.send(&delimiter).unwrap();
        server.send(&ping).unwrap();
        server.send(&unnegotiated).unwrap();
        server.send(&delimiter).unwrap();
        assert!(
            thread.join().unwrap().is_err(),
            "an unnegotiated payload was admitted"
        );
        let turn = events.take_turn();
        assert_eq!(
            turn.len(),
            1,
            "the payload error dropped the staged events instead of publishing them"
        );
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must stay one polled unit");
        };
        assert_eq!(bundle.len(), 1, "the staged ping was lost");
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bundled_transfer_refused_by_ingress_is_not_a_successful_handoff() {
        let (root, data) = empty_item_data("bundle-transfer-refused");
        let (send, events) = event_channel();
        // The connection may still receive the bundle after its game consumer
        // has closed. Successful decoding does not mean the target was delivered.
        drop(events);
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server
            .send(
                &play::Clientbound::Transfer(cfg::Transfer {
                    host: "example.net".into(),
                    port: 25566,
                    properties: Vec::new(),
                })
                .encode(),
            )
            .unwrap();
        server.send(&delimiter).unwrap();
        let Err(reason) = thread.join().unwrap() else {
            panic!("a refused bundled transfer was reported as a successful handoff");
        };
        assert_eq!(reason.text, "Disconnected");
        writer.lock().unwrap().take().unwrap().shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn poll_returns_a_whole_bundle_and_never_a_prefix() {
        let (root, data) = empty_item_data("bundle-poll");
        let (send, events) = event_channel_with_capacity(1 << 20);
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        server.send(&delimiter).unwrap();
        server.send(&ping(7).encode()).unwrap();
        server.send(&ping(8).encode()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        // `Session::poll` is `take_turn`: a bundle that is still open is not
        // visible, and a closed one is never visible in parts.
        assert!(events.take_turn().is_empty(), "an open bundle was polled");
        server.send(&delimiter).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let turn = events.take_turn();
        assert_eq!(turn.len(), 1, "poll returned a prefix of the bundle");
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        let Event::Bundle(bundle) = event else {
            panic!("a closed bundle must be one polled unit");
        };
        assert_eq!(bundle.len(), 2);
        assert!(
            matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
        );
        assert!(
            matches!(&bundle[1], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
        );
        // A packet outside delimiters is still its own polled event.
        server.send(&ping(9).encode()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let turn = events.take_turn();
        assert_eq!(turn.len(), 1);
        let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
        assert!(
            matches!(event, Event::Packet(p) if *p == play::Clientbound::Ping(cfg::Ping { id: 9 }))
        );
        writer.lock().unwrap().take().unwrap().shutdown();
        assert!(thread.join().unwrap().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bundle_over_the_ingress_budget_is_rejected() {
        let (root, data) = empty_item_data("bundle-budget");
        // A tiny budget keeps the test allocation small; the check itself is
        // the production one, against the channel's capacity.
        let (send, _events) = event_channel_with_capacity(4 << 10);
        let BundleReceiver {
            mut server,
            writer,
            thread,
        } = bundle_receiver(data, send, crate::raw_payloads::Transport::empty());
        let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
        server.send(&delimiter).unwrap();
        // Retained raw payload plus decoded packet exceeds the 4 KiB budget,
        // long before the 4096-packet cap.
        server
            .send(
                &play::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: "horizon:test-large-bundle".into(),
                    data: vec![0; 8 << 10],
                })
                .encode(),
            )
            .unwrap();
        let Err(error) = thread.join().unwrap() else {
            panic!("a bundle over the retained budget was accepted");
        };
        assert!(
            error.text.contains("byte budget"),
            "unexpected rejection reason: {}",
            error.text
        );
        writer.lock().unwrap().take().unwrap().shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bundle_owns_a_registered_application_payload() {
        use crate::raw_payloads::test_support::{CLIENT_MAIN_CHANNEL, CLIENT_NETWORK_CHANNEL};
        let (root, data) = empty_item_data("bundle-application");
        crate::raw_payloads::test_support::with_client_peer(|payloads, main, network| {
            let (send, events) = event_channel();
            let BundleReceiver {
                mut server,
                writer,
                thread,
            } = bundle_receiver(data, send, payloads);
            let delimiter = play::Clientbound::BundleDelimiter(Empty).encode();
            let application = |channel: &str, byte: u8| {
                play::Clientbound::CustomPayload(cfg::CustomPayload {
                    channel: channel.into(),
                    data: vec![byte],
                })
                .encode()
            };
            server.send(&delimiter).unwrap();
            server.send(&ping(7).encode()).unwrap();
            server.send(&application(CLIENT_MAIN_CHANNEL, 1)).unwrap();
            server
                .send(&application(CLIENT_NETWORK_CHANNEL, 2))
                .unwrap();
            server
                .send(&application(CLIENT_NETWORK_CHANNEL, 3))
                .unwrap();
            server.send(&ping(8).encode()).unwrap();
            // An open bundle neither runs a registered handler nor publishes.
            std::thread::sleep(Duration::from_millis(200));
            assert!(events.take_turn().is_empty(), "an open bundle was polled");
            assert!(
                network.calls().is_empty(),
                "a bundled handler ran before the closing delimiter"
            );
            assert!(
                main.calls().is_empty(),
                "a bundled MAIN handler ran on the network thread"
            );
            server.send(&delimiter).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while events.stats().queued_items == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            // No `Event::RawPayload` was published on its own: the closed bundle
            // is the only receipt, and it carries the payload in packet order.
            let turn = events.take_turn();
            assert_eq!(
                turn.len(),
                1,
                "an application payload was published outside its bundle"
            );
            let (event, _credit) = turn.into_iter().next().unwrap().into_parts();
            let Event::Bundle(bundle) = event else {
                panic!("a closed bundle must stay one polled unit");
            };
            assert_eq!(bundle.len(), 3, "the bundle lost or gained an event");
            assert!(
                matches!(&bundle[0], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 7 }))
            );
            assert!(
                matches!(&bundle[1], Event::RawPayload(incoming) if incoming.id.0 == CLIENT_MAIN_CHANNEL),
                "the registered payload is not owned by the bundle"
            );
            assert!(
                matches!(&bundle[2], Event::Packet(p) if **p == play::Clientbound::Ping(cfg::Ping { id: 8 }))
            );
            // The NETWORK handlers ran in bundle order, inside the group.
            assert_eq!(network.calls(), vec![2, 3]);
            // A MAIN handler executes only when the game applies the payload.
            assert!(main.calls().is_empty());
            assert!(
                events.take_turn().is_empty(),
                "the payload was also published separately"
            );
            writer.lock().unwrap().take().unwrap().shutdown();
            assert!(thread.join().unwrap().is_err());
            std::fs::remove_dir_all(root).unwrap();
        });
    }

    /// The disconnect screen's title reads how far the connection got (#20899): an address
    /// that never opens ends in `ConnectScreen`'s connect thread, a login kick in
    /// `ClientHandshakePacketListenerImpl.onDisconnect`, and a kick in configuration, after
    /// `handleLoginFinished`, in `ClientCommonPacketListenerImpl`.
    #[test]
    fn a_session_reports_how_far_it_got_before_it_ended() {
        let (root, data) = empty_item_data("reached");
        let ended = |session: &Session| loop {
            let receipt = session
                .events
                .recv_timeout_owned(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("the session did not end"));
            if let Event::Disconnected { .. } = receipt.into_parts().0 {
                break session.reached();
            }
        };
        let lang = Arc::new(Language::new());
        let unparsable = Session::connect(
            "",
            "Probe",
            None,
            cfg::ClientInformation::new(2),
            lang.clone(),
            Arc::clone(&data),
        );
        assert_eq!(ended(&unparsable), Reached::Connecting);
        let login = |finish: bool| {
            let (client, server) = horizon_protocol::connection::Pipe::pair();
            let session = Session::connect_local(
                client,
                "Probe",
                None,
                cfg::ClientInformation::new(2),
                lang.clone(),
                Arc::clone(&data),
            );
            let mut server = Connection::local(server);
            server.recv().unwrap(); // the handshake
            server.recv().unwrap(); // the login hello
            if finish {
                send_probe_login_finished(&mut server);
                server.recv().unwrap(); // LoginAcknowledged
                server
                    .send(
                        &cfg::Clientbound::Disconnect(cfg::Disconnect {
                            reason: Tag::String("Not now".into()),
                        })
                        .encode(),
                    )
                    .unwrap();
            } else {
                server
                    .send(
                        &login::Clientbound::Disconnect(login::Disconnect {
                            reason_json: r#"{"text":"Not white-listed"}"#.into(),
                        })
                        .encode(),
                    )
                    .unwrap();
            }
            let reached = ended(&session);
            drop(server);
            reached
        };
        assert_eq!(login(false), Reached::Login);
        assert_eq!(login(true), Reached::LoggedIn);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_play_epoch_drops_send_and_current_epoch_proceeds() {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (_, writer) = Connection::local(client).split();
        let (_, events) = event_channel();
        let session = local_test_session(writer, events, "Player");
        let mut server = Connection::local(server);
        let tick_end = play::Serverbound::ClientTickEnd(Empty);
        let stale_ping =
            play::Serverbound::PingRequest(horizon_protocol::packets::status::Ping { time: 99 });

        // Initial epoch 0 matches on both sides: send proceeds.
        session.send(tick_end.clone());
        let (id, bytes) = server.recv().unwrap();
        assert_eq!(play::Serverbound::decode(id, &bytes).unwrap(), tick_end);

        // Network thread advanced play_epoch to 1; game thread has not yet processed Reconfigured.
        session.play_epoch.store(1, Ordering::Release);
        session.send(stale_ping);

        // Once game thread updates client_play_epoch to 1, sends proceed and stale_ping was dropped.
        session.set_client_play_epoch(1);
        session.send(tick_end.clone());
        let (id, bytes) = server.recv().unwrap();
        assert_eq!(play::Serverbound::decode(id, &bytes).unwrap(), tick_end);
    }

    #[test]
    fn lookahead_defers_keepalive_inside_open_bundle_and_preserves_stream_order() {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let (mut reader, writer) = Connection::local(client).split();
        let shared_writer = Arc::new(Mutex::new(Some(QueuedWriter::new(writer).unwrap())));
        let recorder: RecorderSlot = Arc::new(Mutex::new(None));
        let (send, recv) = event_channel_with_capacity(ping_charge());
        let (mut server_reader, mut server_writer) = Connection::local(server).split();
        server_reader.set_read_timeout(Some(WAIT)).unwrap();

        // One ping fills the queue. Keep the consumer alive until the waiting ping is published.
        assert!(send.send_waiting(Event::Packet(Box::new(ping(1)))).is_ok());
        for packet in [
            play::Clientbound::BundleDelimiter(Empty),
            keepalive(77),
            ping(99),
            play::Clientbound::BundleDelimiter(Empty),
            keepalive(88),
        ] {
            server_writer.send(&packet.encode()).unwrap();
        }

        let waiter = std::thread::spawn(move || {
            let mut lookahead = KeepAliveLookahead::new();
            let lang = Language::default();
            assert!(
                lookahead
                    .wait_for_room(
                        &mut reader,
                        &shared_writer,
                        &recorder,
                        &send,
                        &lang,
                        Event::Packet(Box::new(ping(2))),
                        |r| refusal(r, &lang),
                    )
                    .is_ok()
            );
            lookahead
        });

        // Only the KeepAlive after the closing delimiter may be answered. Its reply also
        // proves the whole bundle was read under pressure, so it is safe to release credit.
        let (id, body) = server_reader.recv().expect("no reply outside the bundle");
        assert_eq!(
            play::Serverbound::decode(id, &body).unwrap(),
            play::Serverbound::KeepAlive(cfg::KeepAlive { id: 88 })
        );
        assert_eq!(recv.take_turn().len(), 1);
        let mut lookahead = waiter.join().unwrap();
        assert_eq!(recv.take_turn().len(), 1);

        use horizon_protocol::ids::play::clientbound::{BUNDLE_DELIMITER, KEEP_ALIVE, PING};
        let mut ids = Vec::new();
        while let Some((id, _, answered)) = lookahead.pop_front() {
            ids.push((id, answered));
        }
        assert_eq!(
            ids,
            [
                (BUNDLE_DELIMITER, false),
                (KEEP_ALIVE, false),
                (PING, false),
                (BUNDLE_DELIMITER, false),
                (KEEP_ALIVE, true),
            ]
        );
        assert!(server_reader.recv().is_err(), "unexpected second reply");
    }
}
