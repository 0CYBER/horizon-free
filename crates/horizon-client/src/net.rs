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
mod configure;
mod early_join;
mod login_flow;
#[cfg(test)]
#[path = "net/mod_packet_tests.rs"]
mod mod_packet_tests;
mod play_loop;
pub(crate) mod queued_writer;
mod reason;
mod server_version;
mod status_ping;

use configure::configure;
pub use login_flow::older_servers_enabled;
use login_flow::{
    LoginAttempt, login_once, older_server, pinged_version, pinned_older_server, run,
};
#[cfg(test)]
use login_flow::{
    RATE_LIMIT_MAX_WAITS, RATE_LIMIT_MIN_WAIT, next_rate_limit_wait, older_servers_setting,
    wait_cancellable, wait_out_rate_limit,
};
#[cfg(test)]
use play_loop::{KeepAliveLookahead, decode_legacy_player_position, refusal};
use play_loop::{deliver, publish_disconnect, receive_application, receive_play};
#[cfg(test)]
pub(crate) use reason::JOINS_FRIENDS_IN_TEST;
#[cfg(test)]
use reason::connecting_line;
use reason::{
    connect_failed, connection_lost, continues_after_failed_join, join_friend, lan_target,
    log_connecting, status, tr,
};
pub use reason::{
    friends_relay_setting, is_invite, joins_friends, json_text, keep_releases_in, load_language,
    logged_reason, save_friends_relay, shown_address,
};
use status_ping::status_exchange;
#[cfg(test)]
use status_ping::{legacy_ping_request, parse_legacy_status};
pub use status_ping::{ping, ping_legacy, ping_status};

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
    /// The frozen receiving turn, retaining every input credit through its actor.
    #[horizon_mod_api_macros::replaceable]
    pub fn poll(&self) -> Vec<ingress::OwnedReceipt<Event>> {
        self.events.take_turn()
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

/// Shown when an online-mode server asks a client without an account to authenticate.
pub const NOT_SIGNED_IN: &str = "This server is in online mode. Sign in with your Microsoft account in the Horizon launcher to join it.";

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

/// A server brand this client negotiates Horizon's protocol with. Velocity
/// appends ` (Velocity)` to the brand the server sent, so we accept both
/// `"horizon"` and `"horizon (Velocity)"` explicitly without matching
/// arbitrary `"horizon (...)"` prefixes.
pub fn horizon_server_brand(brand: &str) -> bool {
    matches!(brand, "horizon" | "horizon (Velocity)")
}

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

#[cfg(test)]
mod tests;
