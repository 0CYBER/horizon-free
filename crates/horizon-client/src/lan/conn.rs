//! One accepted connection: handshake, status ping, login (offline, or online
//! with encryption and the session service's verdict) and the
//! configuration phase (ServerStatusPacketListenerImpl,
//! ServerLoginPacketListenerImpl, ServerConfigurationPacketListenerImpl). A
//! player that completes configuration continues in the play state on the
//! network threads ([`io_pool`]): they forward decoded packets to the game
//! thread, frame, compress and encrypt what the game queues, and keep the
//! keep-alive schedule on their own so a long tick never times a client out.
mod cauldron_wire;
#[cfg(test)]
mod payload_order_tests;
mod payloads;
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

impl Default for ConfigurationLimits {
    fn default() -> Self {
        Self {
            automatic: CONFIGURATION_LIMIT,
            prompt: PROMPT_LIMIT,
            pack_load: PACK_LOAD_LIMIT,
        }
    }
}
/// Closes a configuring connection when its deadline passes, from a thread of its own: a write
/// to a client that doesn't read (a registry burst into a full window, the queued writer's drain
/// at the hand-off) blocks where no read deadline reaches, and each bit of progress renews
/// [`WRITE_TIMEOUT`]. The steps the client completes by itself share [`CONFIGURATION_LIMIT`] in
/// wall time; a prompt holds its own deadline instead ([`Self::pause`]), the server's own work
/// none. A memory connection (the integrated server's own player) has no watch.
struct ConfigurationWatch {
    shared: Option<Arc<(std::sync::Mutex<WatchState>, std::sync::Condvar)>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// What is left of the automatic steps' allowance, and since when it runs.
    left: Duration,
    since: Option<Instant>,
    /// Closes the connection from the configuring thread, for a deadline that passed before the
    /// watch thread woke to it ([`Self::expired`]).
    closer: Option<horizon_protocol::connection::Closer>,
}

#[derive(Default)]
struct WatchState {
    deadline: Option<Instant>,
    #[cfg(windows)]
    automatic_left: Duration,
    done: bool,
    fired: bool,
}

impl ConfigurationWatch {
    /// Starts the watch with the automatic steps' allowance running.
    fn start(c: &Connection, automatic: Duration) -> Result<Self, String> {
        let mut watch = Self {
            shared: None,
            thread: None,
            left: automatic,
            since: None,
            closer: None,
        };
        if c.is_memory() {
            return Ok(watch);
        }
        let closer = c.reader.closer().map_err(|e| e.to_string())?;
        watch.closer = Some(c.reader.closer().map_err(|e| e.to_string())?);
        let shared = Arc::new((
            std::sync::Mutex::new(WatchState::default()),
            std::sync::Condvar::new(),
        ));
        let watched = shared.clone();
        let thread = std::thread::Builder::new()
            .name("horizon-configuration-watch".into())
            .spawn(move || {
                let (state, wake) = &*watched;
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                while !s.done {
                    s = match s.deadline {
                        Some(at) if Instant::now() >= at => {
                            s.fired = true;
                            closer.close();
                            return;
                        }
                        Some(at) => {
                            let left = at.saturating_duration_since(Instant::now());
                            wake.wait_timeout(s, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0
                        }
                        None => wake.wait(s).unwrap_or_else(|e| e.into_inner()),
                    };
                }
            })
            .map_err(|e| format!("cannot watch configuration: {e}"))?;
        watch.shared = Some(shared);
        watch.thread = Some(thread);
        watch.resume();
        Ok(watch)
    }

    /// Whether the deadline fired: one that passed fires here, under the watch's lock, should the
    /// watch thread not have woken to it yet. A phase change or the stop checks it first, so a
    /// deadline missed while the configuring thread worked never gives way to a later one.
    fn expired(&self, s: &mut WatchState) -> bool {
        if !s.fired && s.deadline.is_some_and(|at| Instant::now() >= at) {
            s.fired = true;
            if let Some(closer) = &self.closer {
                closer.close();
            }
        }
        s.fired
    }

    fn set(&self, deadline: Option<Instant>) {
        if let Some(shared) = &self.shared {
            let (state, wake) = &**shared;
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if self.expired(&mut s) {
                return;
            }
            s.deadline = deadline;
            #[cfg(windows)]
            {
                s.automatic_left = self.left;
            }
            wake.notify_one();
        }
    }

    /// A queued write can start while the automatic clock is paused and still
    /// be blocked when that clock resumes. Windows keeps the timeout chosen at
    /// the start of the write. Cap a single send by the remaining allowance even
    /// then, without charging a prompt or the server's own work to that clock.
    #[cfg(windows)]
    fn limit_writes(&self, connection: &mut Connection) -> Result<(), String> {
        let Some(shared) = self.shared.clone() else {
            return Ok(());
        };
        connection
            .writer
            .limit_writes(move || {
                let state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                match state.deadline {
                    Some(at) => state
                        .automatic_left
                        .min(at.saturating_duration_since(Instant::now())),
                    None => state.automatic_left,
                }
            })
            .map_err(|e| e.to_string())
    }

    /// The automatic steps' allowance stops running; `limit` from now holds instead, or no
    /// deadline at all.
    fn pause(&mut self, limit: Option<Duration>) {
        if let Some(since) = self.since.take() {
            self.left = self.left.saturating_sub(since.elapsed());
        }
        self.set(limit.map(|limit| Instant::now() + limit));
    }

    /// The automatic steps' allowance runs again, from what is left of it.
    fn resume(&mut self) {
        let now = Instant::now();
        self.since = Some(now);
        self.set(Some(now + self.left));
    }

    /// Stops the watch: whether a deadline passed first, and it closed the connection.
    fn finish(mut self) -> bool {
        self.stop()
    }

    fn stop(&mut self) -> bool {
        let Some(shared) = self.shared.take() else {
            return false;
        };
        let fired = {
            let (state, wake) = &*shared;
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            let fired = self.expired(&mut s);
            s.done = true;
            wake.notify_one();
            fired
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        fired
    }
}

impl Drop for ConfigurationWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Vanilla's server-side disconnect during login is a JSON component.
fn login_disconnect(c: &mut Connection, reason: &horizon_core::nbt::Tag) {
    let json = component_json(reason);
    let _ =
        c.send(&login::Clientbound::Disconnect(login::Disconnect { reason_json: json }).encode());
}

/// A component as ComponentSerialization.CODEC writes it with JsonOps (and
/// Gson without HTML escaping): plain text collapses to a string, the
/// content fields come first, then `extra`, then the style.
pub fn component_json(tag: &horizon_core::nbt::Tag) -> String {
    component_value(tag).compact()
}
pub fn component_value(tag: &horizon_core::nbt::Tag) -> crate::server::json::Json {
    use crate::server::json::Json;
    use horizon_core::nbt::Tag;
    const ORDER: &[&str] = &[
        "type",
        "text",
        "translate",
        "fallback",
        "with",
        "score",
        "selector",
        "separator",
        "keybind",
        "nbt",
        "interpret",
        "block",
        "entity",
        "storage",
        "source",
        "object",
        "sprite",
        "atlas",
        "player",
        "hat",
        "extra",
        "color",
        "shadow_color",
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
        "click_event",
        "hover_event",
        "insertion",
        "font",
    ];
    match tag {
        Tag::String(s) => Json::String(s.to_string_lossy()),
        Tag::List(items) => Json::Array(items.iter().map(component_value).collect()),
        Tag::Compound(map) => {
            if map.len() == 1
                && let Some(Tag::String(t)) = map.get(&horizon_core::nbt::JavaString::from("text"))
            {
                return Json::String(t.to_string_lossy());
            }
            let mut keys: Vec<String> = map.keys().map(|k| k.to_string_lossy()).collect();
            keys.sort_by_key(|k| ORDER.iter().position(|o| o == k).unwrap_or(ORDER.len()));
            Json::Object(
                keys.into_iter()
                    .map(|k| {
                        let v = &map[&horizon_core::nbt::JavaString::from(k.as_str())];
                        let value = match v {
                            Tag::Byte(b) => Json::Bool(*b != 0),
                            Tag::Int(i) => Json::Number(i.to_string()),
                            other => component_value(other),
                        };
                        (k, value)
                    })
                    .collect(),
            )
        }
        Tag::Byte(b) => Json::Bool(*b != 0),
        Tag::Int(i) => Json::Number(i.to_string()),
        Tag::Long(i) => Json::Number(i.to_string()),
        Tag::Short(i) => Json::Number(i.to_string()),
        Tag::Float(bits) => finite_number(f64::from(f32::from_bits(*bits))),
        Tag::Double(bits) => finite_number(f64::from_bits(*bits)),
        _ => Json::Null,
    }
}
fn finite_number(value: f64) -> crate::server::json::Json {
    use crate::server::json::Json;
    if value.is_finite() {
        Json::Number(value.to_string())
    } else {
        Json::Null
    }
}

/// The inverse of [`component_value`]: a JSON component (a server.properties
/// prompt) as ComponentSerialization.CODEC writes it with NbtOps. An array is
/// its first component with the rest appended (`createFromList`); a list of
/// components mixing plain strings and objects has the strings as `{text}`.
pub fn component_tag(v: &crate::server::json::Json) -> horizon_core::nbt::Tag {
    use crate::server::json::Json;
    use horizon_core::nbt::{JavaString, Tag};
    fn list(items: &[Json]) -> Tag {
        same_kind(items.iter().map(component_tag).collect())
    }
    fn same_kind(mut tags: Vec<Tag>) -> Tag {
        if tags.iter().any(|t| matches!(t, Tag::Compound(_))) {
            for t in &mut tags {
                if let Tag::String(s) = t {
                    *t = Tag::compound([("text", Tag::String(s.clone()))]);
                }
            }
        }
        Tag::List(tags)
    }
    fn value(v: &Json) -> Tag {
        match v {
            Json::Bool(b) => Tag::Byte(i8::from(*b)),
            Json::Number(n) => n.parse().map_or_else(
                |_| Tag::Double(n.parse::<f64>().unwrap_or(0.0).to_bits()),
                Tag::Int,
            ),
            Json::String(s) => Tag::String(JavaString::from(s.as_str())),
            Json::Array(items) => list(items),
            Json::Object(members) => Tag::compound(
                members
                    .iter()
                    .map(|(k, v)| (k.as_str(), value(v)))
                    .collect::<Vec<_>>(),
            ),
            Json::Null => Tag::String(JavaString::from("")),
        }
    }
    match v {
        Json::Array(items) if !items.is_empty() => {
            let mut first = component_tag(&items[0]);
            if let Tag::String(s) = &first {
                first = Tag::compound([("text", Tag::String(s.clone()))]);
            }
            if let Tag::Compound(map) = &mut first {
                let mut extra = match map.remove(&JavaString::from("extra")) {
                    Some(Tag::List(e)) => e,
                    _ => Vec::new(),
                };
                extra.extend(items[1..].iter().map(component_tag));
                map.insert(JavaString::from("extra"), same_kind(extra));
            }
            first
        }
        Json::Object(members) => {
            if let [(key, Json::String(text))] = members.as_slice()
                && key == "text"
            {
                return Tag::String(JavaString::from(text.as_str()));
            }
            Tag::compound(
                members
                    .iter()
                    .map(|(k, v)| {
                        let tag = match k.as_str() {
                            "extra" | "with" => match v {
                                Json::Array(items) => list(items),
                                other => value(other),
                            },
                            _ => value(v),
                        };
                        (k.as_str(), tag)
                    })
                    .collect::<Vec<_>>(),
            )
        }
        Json::String(s) | Json::Number(s) => Tag::String(JavaString::from(s.as_str())),
        Json::Bool(b) => Tag::String(JavaString::from(b.to_string().as_str())),
        _ => Tag::String(JavaString::from("")),
    }
}

/// StringUtil.isValidPlayerName.
pub fn valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.chars().all(|c| c as u32 > 32 && (c as u32) < 127)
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
impl PlayerSender {
    /// The older release the player's client is on, `None` for the pinned one, whether this connection
    /// translates for it or the proxy in front does.
    pub fn client_release(&self) -> Option<horizon_protocol::adapter::ServerVersion> {
        self.older_client.or(self.info.behind_proxy)
    }

    /// The protocol number of the release the player's client is on ([`Self::client_release`]).
    pub fn client_protocol(&self) -> i32 {
        self.client_release().unwrap_or_default().protocol()
    }

    /// Optional client-reported Horizon build from configuration, for diagnostics only.
    pub(super) fn client_build(&self) -> Option<&str> {
        self.info.client_build.as_deref()
    }

    /// This player's far terrain seat, made when its connection entered play.
    pub fn far_seat(&self) -> Option<Arc<crate::lod_net::Seat>> {
        self.info.far.get()?.upgrade()
    }
    /// This player's far terrain seat is `seat`, from now on, for every clone of the sender.
    pub(crate) fn set_far_seat(&self, seat: &Arc<crate::lod_net::Seat>) {
        let _ = self.info.far.set(Arc::downgrade(seat));
    }
    /// The player is about to be told of another level (a `Respawn` or a `Login`):
    /// far terrain judges nothing of it until the tick has settled it there
    /// (`lod_net::Seat::unsettle`). Call it before queueing the packet.
    pub fn level_changing(&self) {
        if let Some(seat) = self.far_seat() {
            seat.unsettle();
        }
    }
    #[cfg(any(test, feature = "test-payload-probe"))]
    pub(crate) fn payload_diagnostic_observer(&self) -> Box<dyn Fn() -> String + Send + Sync> {
        let pending = Arc::downgrade(&self.pending);
        let held = Arc::downgrade(&self.held);
        let (outbox, kind) = match &self.to {
            To::Pool(outbox, _) => (Some(Arc::downgrade(outbox)), "pool"),
            To::Disabled => (None, "disabled"),
            To::Virtual(_) => (None, "virtual"),
            To::Channel(_) => (None, "test channel"),
        };
        Box::new(move || {
            let pending = pending.upgrade().map(|p| p.load(Ordering::Acquire));
            let live = outbox.as_ref().and_then(std::sync::Weak::upgrade);
            let window = live
                .as_ref()
                .map(|o| o.pending.payload_counter().load(Ordering::Acquire))
                .or(pending)
                .map(|p| io_pool::MAX_PENDING.saturating_sub(p));
            let held = match held.upgrade() {
                Some(held) => match held.try_lock() {
                    Ok(h) => format!(
                        "items={} bytes={}",
                        h.len(),
                        h.iter().map(|body| body.len()).sum::<usize>()
                    ),
                    Err(_) => "busy/poisoned".into(),
                },
                None => "owner dropped".into(),
            };
            let outbox = match &outbox {
                Some(_) => live
                    .map(|o| o.diagnostics())
                    .unwrap_or_else(|| "outbox owner dropped".into()),
                None => kind.into(),
            };
            format!(
                "server window={window:?} capacity={} pending_charge={pending:?} (None=owner dropped) held={held} {outbox}",
                io_pool::MAX_PENDING
            )
        })
    }
    /// The immutable codec snapshot and live epochs for this connection.
    pub fn payload_transport(&self) -> &Arc<Transport> {
        &self.payload_transport
    }
    /// Frozen physical framing, used to reject before copying a large raw body.
    pub(crate) fn payload_framing(&self) -> horizon_protocol::connection::Framing {
        self.framing
    }
    pub(crate) fn payload_capacity(&self) -> usize {
        io_pool::MAX_PENDING
    }
    /// A sender whose packets go to `tx` (a test's).
    pub fn new(tx: Sender<Out>, pending: Arc<AtomicUsize>) -> Self {
        Self {
            undrained: Arc::default(),
            pending,
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Network(None),
            to: To::Channel(tx),
            wire: None,
            payload_transport: Transport::empty(),
            hidden_cauldron_kind: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        }
    }
    #[cfg(test)]
    pub(crate) fn new_with_payload_transport(
        tx: Sender<Out>,
        pending: Arc<AtomicUsize>,
        transport: Arc<Transport>,
    ) -> Self {
        let mut sender = Self::new(tx, pending);
        sender.payload_transport = transport;
        sender
    }
    /// Real bounded output queue without socket adoption, for executor tests.
    #[cfg(test)]
    pub(crate) fn payload_executor_test_sender(
        transport: Arc<Transport>,
    ) -> (Self, impl Fn() -> Vec<Vec<u8>>) {
        let pending = Arc::default();
        let outbox = io_pool::Outbox::new(Arc::clone(&pending), false).unwrap();
        let inspect = outbox.clone();
        let sender = Self {
            payload_transport: transport,
            hidden_cauldron_kind: None,
            undrained: Arc::default(),
            pending,
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Memory,
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        };
        (sender, move || inspect.queued_contents())
    }
    /// A sender whose keep-alive clock has run out, for hub timeout tests.
    #[cfg(test)]
    pub(crate) fn timed_out_for_test() -> Self {
        let (mut sender, _inspect) = Self::payload_executor_test_sender(Transport::empty());
        let To::Pool(outbox, _) = &sender.to else {
            unreachable!("payload_executor_test_sender uses the pool");
        };
        sender.to = To::Pool(
            outbox.clone(),
            Arc::new(KeepAliveWatch {
                start: Instant::now() - Duration::from_secs(31),
                alive: Arc::new(AtomicI64::new(-1)),
            }),
        );
        sender
    }
    /// A connectionless actor has no writer, queue or packet delivery.
    pub fn disabled() -> Self {
        Self::with_to(To::Disabled)
    }
    /// A virtual operator actor captures feedback and menu packets into an in-memory ring buffer
    /// with no TCP socket or network thread.
    pub fn virtual_capture(sink: Arc<super::virtual_op::CaptureSink>) -> Self {
        Self::with_to(To::Virtual(sink))
    }
    /// The virtual operator capture sink, when this sender backs a virtual operator.
    pub fn virtual_sink(&self) -> Option<&Arc<super::virtual_op::CaptureSink>> {
        match &self.to {
            To::Virtual(sink) => Some(sink),
            _ => None,
        }
    }
    fn with_to(to: To) -> Self {
        Self {
            undrained: Arc::default(),
            pending: Arc::default(),
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing: horizon_protocol::connection::Framing::Network(None),
            to,
            wire: None,
            payload_transport: Transport::empty(),
            hidden_cauldron_kind: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        }
    }
    /// The bytes received from and sent to the client on the wire so far.
    pub fn wire_bytes(&self) -> Option<(u64, u64)> {
        self.wire.as_ref().map(|c| {
            (
                c.bytes_in.load(Ordering::Relaxed).max(0) as u64,
                c.bytes_out.load(Ordering::Relaxed).max(0) as u64,
            )
        })
    }
    /// Whether the client has answered no keep-alive for too long.
    pub fn timed_out(&self) -> bool {
        matches!(&self.to, To::Pool(_, watch) if watch.timed_out())
    }
    /// Close the connection now, dropping what is still queued for it.
    pub fn close(&self) {
        self.payload_transport.close();
        if let To::Pool(outbox, _) = &self.to {
            outbox.send(Vec::new(), Some(io_pool::End::Close));
        }
    }
    fn held(&self) -> std::sync::MutexGuard<'_, Vec<Body>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// [`io_pool::reserve`] for a body to send, which a failed reservation closes the connection
    /// for. A memory connection (the integrated server's own player, a splitscreen player) is not
    /// bounded, as its outbox isn't (`Outbox::new`'s `capped`): it reads what it is sent as it
    /// comes, and its first view arrives in one burst that can pass MAX_PENDING (a reopened
    /// world's chunks all load from disk at once). Bounding it closed the connection with no
    /// reason, "End of stream": #12849, then again #18313. Keep this exemption.
    fn reserve_body(&self, cost: usize) -> bool {
        if matches!(self.framing, horizon_protocol::connection::Framing::Memory) {
            self.pending.fetch_add(cost, Ordering::AcqRel);
            return true;
        }
        io_pool::reserve(&self.pending, cost)
    }
    /// A body framed ahead of the connection's session ([`Self::prepare_payload`]: a mod's plugin message) under
    /// the id this player's client knows the packet by. 1.21.4 and older number custom_payload one up from
    /// 26.3, so 26.3's id reads there as custom_chat_completions and drops the client. `None` when the client
    /// has no such packet.
    pub fn body_for_client(
        &self,
        state: horizon_protocol::State,
        body: Vec<u8>,
    ) -> Option<Vec<u8>> {
        match self.older_client {
            Some(version) => version.clientbound_body_down(state, body),
            None => Some(body),
        }
    }
    pub fn send(&self, body: Vec<u8>) {
        self.send_body(body.into());
    }
    /// Whether this client was sent `uuid`'s tab list entry and no removal since.
    pub fn has_tab_entry(&self, uuid: u128) -> bool {
        self.tab().listed.contains(&uuid)
    }
    /// A private name belongs to this entry only. Refuse an add still up for a ruling or
    /// an entry about to be removed. Look for just this UUID without cloning the whole list.
    pub(crate) fn set_private_name(&self, uuid: u128, private: bool) -> bool {
        let held = self.held();
        let mut tab = self.tab();
        if !tab.listed.contains(&uuid) {
            return false;
        }
        let mut removed = false;
        let mut check = |change| {
            removed |= matches!(change, TabChange::Clear)
                || matches!(change, TabChange::Remove(id) if id == uuid);
        };
        tab.ruling.iter().copied().for_each(&mut check);
        tab_changes(&held, check);
        if removed {
            return false;
        }
        if private {
            tab.private_names.insert(uuid);
        } else {
            tab.private_names.remove(&uuid);
        }
        true
    }
    pub(crate) fn has_private_name(&self, uuid: u128) -> bool {
        self.tab().private_names.contains(&uuid)
    }
    fn tab(&self) -> std::sync::MutexGuard<'_, Tab> {
        self.info.tab.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Changes whenever a packet changed the client's tab list.
    pub(crate) fn tab_version(&self) -> u64 {
        self.info.tab_version.load(Ordering::Acquire)
    }
    /// The client's tab list, as it is and as the packets still waiting will leave it.
    pub(crate) fn tab_list(&self) -> TabList {
        // The waiting packets first, as where they are handed over.
        let held = self.held();
        let tab = self.tab();
        let now = tab.listed.clone();
        let mut then = now.clone();
        for change in &tab.ruling {
            change.apply(&mut then);
        }
        let version = self.tab_version();
        drop(tab);
        tab_changes(&held, |change| {
            change.apply(&mut then);
        });
        TabList { now, then, version }
    }
    pub(crate) fn mark_left(&self) {
        self.info.left.store(true, Ordering::Release);
    }
    pub(crate) fn has_left(&self) -> bool {
        self.info.left.load(Ordering::Acquire)
    }

    /// Call with the finished packets about to enter the connection's queue, and hold what it
    /// returns until they are in: it follows their tab list packets under one lock, so the set
    /// changes as the queue does, in the queue's order. A packet a mod's ruling cancels never
    /// comes here.
    #[must_use]
    fn note_tab(&self, bodies: &[Body]) -> Option<std::sync::MutexGuard<'_, Tab>> {
        let mut tab = None;
        tab_changes(bodies, |change| {
            let tab = tab.get_or_insert_with(|| self.tab());
            // The override belongs to a single entry on this connection. A removal a
            // mod cancelled never reaches this point and keeps the name in force.
            match change {
                TabChange::Remove(uuid) => {
                    tab.private_names.remove(&uuid);
                }
                TabChange::Clear => tab.private_names.clear(),
                TabChange::Add(_) => {}
            }
            if change.apply(&mut tab.listed) {
                self.info.tab_version.fetch_add(1, Ordering::Release);
            }
        });
        tab
    }

    fn send_body(&self, body: Body) {
        match &self.to {
            To::Disabled => return,
            To::Virtual(sink) => {
                let _order = self.note_tab(std::slice::from_ref(&body));
                for packet in body.packets() {
                    sink.record_packet(packet);
                }
                return;
            }
            _ => {}
        }
        let from_mod = sent_by_mod();
        // A run a ruling could reach goes out as its packets, each ruled on its own (see
        // `expand_run_for_ruling`); any other run goes whole and is framed packet by packet.
        for body in cauldron_wire::project(body, self.hidden_cauldron_kind) {
            for body in expand_run_for_ruling(body, from_mod) {
                let body = body.marked(from_mod);
                if !self.reserve_body(io_pool::charge(body.retained())) {
                    self.close();
                    return;
                }
                self.count_body(&body);
                self.stage_if_watched(&body);
                if HOLDING.get() || self.staging() {
                    self.held().push(body);
                } else {
                    self.flush();
                    let _order = self.note_tab(std::slice::from_ref(&body));
                    match &self.to {
                        To::Disabled | To::Virtual(_) => {}
                        To::Channel(tx) => {
                            // As one body at a time was: a run's packets each as a packet.
                            if matches!(body, Body::Run(_)) {
                                for packet in body.into_packets() {
                                    drop(tx.send(Out::Packet(packet)));
                                }
                            } else {
                                drop(tx.send(Out::Packet(body.into_vec())));
                            }
                        }
                        To::Pool(outbox, _) => outbox.send(vec![body], None),
                    }
                }
            }
        }
    }
    /// Count a body: each packet of a run under its own id.
    fn count_body(&self, body: &Body) {
        if super::packet_counts::counting() {
            for packet in body.packets() {
                self.packet_counts.add_body(packet);
            }
        }
    }
    /// Packets queued for the network thread or held by the tick, and their bytes.
    pub fn queued(&self) -> (usize, usize) {
        if matches!(self.to, To::Disabled | To::Virtual(_)) {
            return (0, 0);
        }
        let waiting = match &self.to {
            To::Pool(outbox, _) => outbox.queued(),
            To::Channel(_) | To::Disabled | To::Virtual(_) => 0,
        };
        (
            waiting + self.held().len(),
            self.pending.load(Ordering::Relaxed),
        )
    }
    /// The bodies held by this sender during a test tick, before the channel path flattens them.
    #[cfg(test)]
    pub(crate) fn held_bodies(&self) -> Vec<Body> {
        self.held().clone()
    }
    /// Whether the tick holds packets it has not handed to the network thread yet.
    pub fn flush_pending(&self) -> bool {
        !matches!(self.to, To::Disabled | To::Virtual(_)) && !self.held().is_empty()
    }
    /// Several packets in order, as [`Self::send`] each: under one lock
    /// while the tick holds them. Shared bodies stay shared up to the wire.
    pub fn send_many<B: Into<Body>>(&self, bodies: impl IntoIterator<Item = B>) {
        match &self.to {
            To::Disabled => return,
            To::Virtual(sink) => {
                for body in bodies {
                    let body = body.into();
                    let _order = self.note_tab(std::slice::from_ref(&body));
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
                return;
            }
            _ => {}
        }
        if !HOLDING.get() && !self.staging() {
            bodies
                .into_iter()
                .for_each(|body| self.send_body(body.into()));
            return;
        }
        let from_mod = sent_by_mod();
        let mut held = self.held();
        // Each body is projected and held, their charges are reserved as one sum, then they are counted: the
        // same bodies in the same order and the same budget as one body at a time.
        let start = held.len();
        let mut cost = 0usize;
        for body in bodies {
            let body = body.into();
            for body in cauldron_wire::project(body, self.hidden_cauldron_kind) {
                for body in expand_run_for_ruling(body, from_mod) {
                    let body = Body::marked(body, from_mod);
                    cost = cost.saturating_add(io_pool::charge(body.retained()));
                    held.push(body);
                }
            }
        }
        if self.reserve_body(cost) {
            for body in &held[start..] {
                self.count_body(body);
            }
            // A body of a watched id starts staging, as the one-body send does.
            if held[start..].iter().any(body_watched) {
                self.set_staging(true);
            }
            // A watched id starts staging, as [`Self::send_body`] does: it and the rest of the
            // batch wait for the ruling.
            if super::outgoing_watch::any() {
                for body in &held[start..] {
                    self.stage_if_watched(body);
                }
            }
            return;
        }
        // A sum the budget does not take: reserve body by body, so the connection closes at the same body and
        // keeps the ones before it.
        let bodies: Vec<Body> = held.drain(start..).collect();
        for body in bodies {
            if !self.reserve_body(io_pool::charge(body.retained())) {
                self.close();
                return;
            }
            self.count_body(&body);
            self.stage_if_watched(&body);
            held.push(body);
        }
    }
    /// Hand the held packets to the network thread, unless a mod still has to rule on them
    /// ([`Self::set_staging`]): the game's per-tick [`Self::release_ruled`] hands those over.
    pub fn flush(&self) {
        if !self.staging() {
            self.deliver_held();
        }
    }
    /// Whether the held packets wait for the game's ruling.
    pub fn staging(&self) -> bool {
        self.staging.load(Ordering::Relaxed)
    }
    /// Start or stop holding every packet sent to this player (also outside a tick's [`Holding`])
    /// for the mods' `server_packet` ruling. A send of a watched packet id starts it (see
    /// [`super::outgoing_watch`]); the game's tick ends it when it takes the packets.
    pub fn set_staging(&self, on: bool) {
        self.staging.store(on, Ordering::Relaxed);
    }
    /// A watched packet starts staging: it and everything sent after it wait, so nothing overtakes
    /// it. What was sent before it is already out (or held by the tick, and ruled with it).
    fn stage_if_watched(&self, body: &Body) {
        if body_watched(body) {
            self.set_staging(true);
        }
    }
    /// The packets held for the ruling, in order, taken out of the queue. A run held
    /// whole (no watch matched it when it was queued, but one may match a packet in it
    /// by ruling time) is taken as its packets, each ruled on its own: the run's charge
    /// is handed back and its packets' taken instead, and `taken` counts packets, so
    /// the ruling's counts and charges match the send path's expansion of a watched run.
    /// A payload published while staging recorded its place as a count of held bodies;
    /// unpacking a run turns one body into many packets, so its place is remapped to
    /// packets here, in the same step, before a payload published against the new
    /// `taken` can read the old count.
    pub fn take_staged(&self) -> Vec<Body> {
        // The late list first, as in `publish` and `release_ruled`: the drain, the remap
        // and the new `taken` are one step a publishing payload cannot land between.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        let taken_before = self.taken.load(Ordering::Relaxed);
        let held_bodies = {
            let mut held = self.held();
            let mut tab = self.tab();
            tab_changes(&held, |change| tab.ruling.push(change));
            std::mem::take(&mut *held)
        };
        let mut staged = Vec::with_capacity(held_bodies.len());
        // How many packets each held body was taken as: a run dropped for want of budget
        // (below) counts none, so a late place behind it lands behind what was taken.
        let mut taken_as = Vec::with_capacity(held_bodies.len());
        for body in held_bodies {
            if matches!(body, Body::Run(_)) {
                let cost = io_pool::charge(body.retained());
                let unpacked = body.unpack();
                self.pending.fetch_sub(cost, Ordering::AcqRel);
                let sum = unpacked.iter().fold(0usize, |sum, packet| {
                    sum.saturating_add(io_pool::charge(packet.retained()))
                });
                if !self.reserve_body(sum) {
                    // Uncharged, these packets are not handed out: a ruling that cancelled
                    // or replaced one would refund a charge never taken (as `send` drops
                    // the body it could not reserve).
                    self.close();
                    taken_as.push(0);
                    continue;
                }
                taken_as.push(unpacked.len());
                staged.extend(unpacked);
            } else {
                taken_as.push(1);
                staged.push(body);
            }
        }
        // `before[i]` is how many packets the first `i` held bodies were taken as. A late
        // payload at or behind `taken_before` was already remapped by an earlier take.
        let mut before = Vec::with_capacity(taken_as.len() + 1);
        let mut total = 0usize;
        before.push(total);
        for count in &taken_as {
            total += count;
            before.push(total);
        }
        for payload in late.iter_mut() {
            if let Some(at) = payload.at.checked_sub(taken_before) {
                payload.at = taken_before + before[at.min(taken_as.len())];
            }
        }
        self.taken
            .store(taken_before + staged.len(), Ordering::Relaxed);
        staged
    }
    /// The mods' ruling on packets [`Self::take_staged`] took: kept ones go out as they were,
    /// cancelled ones are dropped, replaced ones go out with their new bytes (id included), all
    /// ahead of what was sent meanwhile, then everything held is handed to the network thread.
    pub fn release_ruled(&self, ruled: impl IntoIterator<Item = (Body, Ruling)>) {
        let mut out = Vec::new();
        // Where each packet that was ruled on starts in `out`, so a payload sent before it stays before it.
        let mut starts = Vec::new();
        for (body, ruling) in ruled {
            starts.push(out.len());
            match ruling {
                Ruling::Keep => out.push(body),
                Ruling::Cancel => self.refund(&body),
                Ruling::Replace(bytes) => {
                    self.refund(&body);
                    let new = Body::from(bytes);
                    if !self.reserve_body(io_pool::charge(new.retained())) {
                        self.close();
                        return;
                    }
                    out.push(new);
                }
            }
        }
        let ruled_len = out.len();
        let ruled_count = starts.len();
        starts.push(ruled_len);
        // The late list stays locked until staging has ended: a payload published meanwhile either
        // is in this drain or sees staging off and goes out by itself, never parked behind it.
        let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
        let late_now = std::mem::take(&mut *late);
        self.taken.store(0, Ordering::Relaxed);
        let mut rest = out;
        rest.append(&mut self.held());
        self.deliver_in_order(rest, late_now, |at| match at.checked_sub(ruled_count) {
            None => starts[at],
            Some(after) => ruled_len + after,
        });
        self.tab().ruling.clear();
        // Only now: what a mod sent while it ruled stayed behind what it ruled on.
        self.set_staging(false);
        drop(late);
    }
    /// Hand `rest` over with each late payload between the packets sent before and after it: `place`
    /// turns a payload's recorded position into an index of `rest`.
    fn deliver_in_order(
        &self,
        mut rest: Vec<Body>,
        late: Vec<LatePayload>,
        place: impl Fn(usize) -> usize,
    ) {
        // `late` is in sending order: each goes in right after the packets sent before it.
        let mut done = 0;
        for payload in late {
            let at = place(payload.at).clamp(done, done + rest.len());
            let mut segment: Vec<Body> = rest.drain(..at - done).collect();
            done = at;
            self.deliver_bodies(&mut segment);
            self.publish_late(payload);
        }
        self.deliver_bodies(&mut rest);
    }
    /// Hand `bodies` to the network thread, in order.
    fn deliver_bodies(&self, bodies: &mut Vec<Body>) {
        if bodies.is_empty() {
            return;
        }
        let _order = match &self.to {
            To::Disabled => None,
            _ => self.note_tab(bodies),
        };
        match &self.to {
            To::Disabled => bodies.clear(),
            To::Virtual(sink) => {
                for body in bodies.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(bodies)))),
            To::Pool(outbox, _) => outbox.send_from(bodies, None),
        }
    }
    /// Queue a payload (or bundle) that waited for a ruling, with the charge it reserved.
    fn publish_late(&self, payload: LatePayload) {
        if let To::Pool(outbox, _) = &self.to {
            // A refused payload gives its charge back itself, as it drops.
            match payload.body {
                LatePayloadBody::Single(bytes, cost) => {
                    outbox.publish(bytes, cost);
                }
                LatePayloadBody::Bundle(packets) => {
                    outbox.publish_many(packets);
                }
            }
        }
    }
    /// Give back what a body that is not sent was charged.
    fn refund(&self, body: &Body) {
        self.pending
            .fetch_sub(io_pool::charge(body.retained()), Ordering::AcqRel);
    }
    fn deliver_held(&self) {
        let mut held = self.held();
        if held.is_empty() {
            return;
        }
        let _order = match &self.to {
            To::Disabled => None,
            _ => self.note_tab(&held),
        };
        match &self.to {
            To::Disabled => held.clear(),
            To::Virtual(sink) => {
                for body in held.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(&mut *held)))),
            To::Pool(outbox, _) => outbox.send_from(&mut held, None),
        }
        if held.capacity() > 512 {
            held.shrink_to(64);
        }
    }
    /// Send a play disconnect with this reason after what was sent before,
    /// then close.
    pub fn disconnect(&self, reason: horizon_core::nbt::Tag) {
        self.payload_transport.close();
        {
            // What was held and the payloads parked behind it, in the order they were sent.
            let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
            let late_now = std::mem::take(&mut *late);
            let held = std::mem::take(&mut *self.held());
            let taken = self.taken.swap(0, Ordering::Relaxed);
            self.deliver_in_order(held, late_now, |at| at.saturating_sub(taken));
        }
        match &self.to {
            To::Disabled => {}
            To::Virtual(sink) => sink.record_disconnect(&reason),
            To::Channel(tx) => drop(tx.send(Out::Disconnect(reason))),
            To::Pool(outbox, _) => {
                let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
                let body = Body::from(body);
                if !self.reserve_body(io_pool::charge(body.retained())) {
                    self.close();
                    return;
                }
                self.count_body(&body);
                outbox.send(vec![body], Some(io_pool::End::Disconnect));
            }
        }
    }
}

/// What `bodies` do to the client's tab list, in order.
fn tab_changes(bodies: &[Body], mut each: impl FnMut(TabChange)) {
    use horizon_protocol::ids::play::clientbound as pid;
    let mut see = |packet: &[u8]| {
        let mut reader = horizon_protocol::buf::Reader::new(packet);
        let Ok(id) = reader.varint() else {
            return;
        };
        let payload = &packet[reader.position()..];
        if id == pid::START_CONFIGURATION {
            each(TabChange::Clear);
            return;
        }
        // Only an update that adds matters: its first action bit.
        let adds = id == pid::PLAYER_INFO_UPDATE && payload.first().is_some_and(|a| a & 1 != 0);
        if !adds && id != pid::PLAYER_INFO_REMOVE {
            return;
        }
        match play::Clientbound::decode(id, payload) {
            Ok(play::Clientbound::PlayerInfoUpdate(p)) => {
                p.entries.iter().for_each(|e| each(TabChange::Add(e.uuid)));
            }
            Ok(play::Clientbound::PlayerInfoRemove(p)) => {
                p.uuids.into_iter().for_each(|u| each(TabChange::Remove(u)));
            }
            _ => {}
        }
    };
    // Borrow each packet where it lies, including those in a shared run.
    for body in bodies {
        match body {
            Body::Run(run) => run.packets().for_each(&mut see),
            one => see(one),
        }
    }
}

/// Whether a mod's hook is running on this thread while a mod watches outgoing packets: what is
/// sent now is marked ([`Body::marked`]) so `server_packet` can tell the mod's own sends.
fn sent_by_mod() -> bool {
    super::outgoing_watch::any() && mod_api::content::crash::current_native_mod().is_some()
}

/// A run as it goes out: itself, unless a mod's ruling could reach its packets, when it is
/// its packets as bodies of their own, each ruled on (and marked) on its own as a body for
/// one packet was. That is when a packet in it is of a watched id, or it was sent while a
/// mod's hook was running (its packets must carry the mark a run cannot). With nothing
/// watched this costs one atomic read.
fn expand_run_for_ruling(body: Body, from_mod: bool) -> OneOrMany {
    if !matches!(body, Body::Run(_)) || !super::outgoing_watch::any() {
        return OneOrMany::One(Some(body));
    }
    if !from_mod && !body_watched(&body) {
        return OneOrMany::One(Some(body));
    }
    OneOrMany::Many(body.unpack().into_iter())
}

/// Whether any packet of `body` is of an id a mod watches.
fn body_watched(body: &Body) -> bool {
    super::outgoing_watch::any()
        && body
            .packets()
            .into_iter()
            .any(super::outgoing_watch::watched_body)
}

/// Held bodies as a test's channel gives them: each packet its own bytes.
fn unshared(held: Vec<Body>) -> Out {
    Out::Packets(
        held.into_iter()
            .flat_map(|body| body.into_packets())
            .collect(),
    )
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

/// Hand every player's held packets to their network threads, waking each
/// thread once: a wake-up costs a system call, and on a busy machine often
/// the rest of the core's time slice. Each player's packets keep their order,
/// also with what is sent to it next.
pub fn flush_all<'a>(senders: impl IntoIterator<Item = &'a PlayerSender>) {
    let mut wake: Vec<&Arc<io_pool::Worker>> = Vec::new();
    for s in senders {
        if s.staging() {
            continue;
        }
        let mut held = s.held();
        if held.is_empty() {
            continue;
        }
        let _order = match &s.to {
            To::Disabled => None,
            _ => s.note_tab(&held),
        };
        match &s.to {
            To::Disabled => held.clear(),
            To::Virtual(sink) => {
                for body in held.drain(..) {
                    for packet in body.packets() {
                        sink.record_packet(packet);
                    }
                }
            }
            To::Channel(tx) => drop(tx.send(unshared(std::mem::take(&mut *held)))),
            To::Pool(outbox, _) => {
                if let Some(worker) = outbox.push_from(&mut held, None)
                    && !wake.iter().any(|w| Arc::ptr_eq(w, worker))
                {
                    wake.push(worker);
                }
            }
        }
        if held.capacity() > 512 {
            held.shrink_to(64);
        }
    }
    wake.into_iter().for_each(|w| w.wake());
}

fn connection_id_allowed(shared: &Shared, host: &str) -> bool {
    let ids = &shared.config.allowed_connection_ids;
    ids.is_empty() || handshake::connection_id(host).is_some_and(|id| ids.contains(&id))
}

/// LegacyQueryHandler: the pre-1.7 server list ping. What the first read
/// holds decides the reply (1.3 and older: no more bytes; 1.4 and 1.5: 0x01;
/// 1.6: 0x01 then the MC|PingHost payload); anything else gets no reply.
fn serve_legacy(mut stream: TcpStream, shared: &Shared) -> Result<(), String> {
    use std::io::{Read, Write};
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    // The bytes of the first read: what arrived together.
    if let Ok(n) = stream.read(&mut chunk) {
        data.extend_from_slice(&chunk[..n]);
    }
    // Before 1.6 there is no host, so a required ID cannot be supplied.
    if data.len() <= 2 && !connection_id_allowed(shared, "") {
        return Ok(());
    }
    let in_string = |d: &[u8], at: &mut usize| -> Option<String> {
        let len = usize::from(u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]));
        let bytes = d.get(*at + 2..*at + 2 + len * 2)?;
        *at += 2 + len * 2;
        Some(String::from_utf16_lossy(
            &bytes
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        ))
    };
    let motd = shared.motd();
    let (online, max) = (shared.listed_online().len(), shared.max_players());
    let body = if data.len() == 1 {
        format!("{motd}\u{a7}{online}\u{a7}{max}")
    } else {
        if data.get(1) != Some(&1) {
            return Ok(());
        }
        if data.len() > 2 {
            // readCustomPayloadPacket.
            let mut at = 3;
            let valid = data[2] == 0xFA
                && in_string(&data, &mut at).as_deref() == Some("MC|PingHost")
                && data
                    .get(at..at + 2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    == Some(data.len().saturating_sub(at + 2))
                && {
                    at += 2;
                    data.get(at).is_some_and(|v| *v >= 73)
                }
                && {
                    at += 1;
                    in_string(&data, &mut at)
                        .is_some_and(|host| connection_id_allowed(shared, &host))
                }
                && data
                    .get(at..at + 4)
                    .is_some_and(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) <= 65535);
            if !valid {
                return Ok(());
            }
        }
        format!(
            "\u{a7}1\0127\0{}\0{motd}\0{online}\0{max}",
            horizon_core::VANILLA_VERSION
        )
    };
    let units: Vec<u16> = body.encode_utf16().collect();
    let mut out = vec![0xFF];
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for u in units {
        out.extend_from_slice(&u.to_be_bytes());
    }
    stream.write_all(&out).map_err(|e| e.to_string())?;
    super::flood::reached(super::flood::Stage::Answered);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Serve an accepted connection, which holds `counted`'s place among the
/// server's until it closes.
pub(super) fn serve(
    stream: TcpStream,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: super::Counted,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    // The first byte, waited for as long as the handshake may: without a timeout a silent
    // socket would hold its thread and its place until the server, full, closed it to make
    // room. Only a socket that sent none is silent; one that sent part of a handshake isn't.
    // LegacyQueryHandler, ahead of the frame decoder while status is on, reads it too. A
    // socket whose timeout can't be set is closed: the peek would wait for good.
    let timeout = |stream: &TcpStream, wait| stream.set_read_timeout(Some(wait));
    timeout(&stream, LOGIN_TIMEOUT).map_err(|err| err.to_string())?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut first = [0u8; 1];
    let peeked = loop {
        match stream.peek(&mut first) {
            // A signal cut the wait short: wait out what is left of it.
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break Err(std::io::ErrorKind::TimedOut.into());
                }
                timeout(&stream, left).map_err(|err| err.to_string())?;
            }
            peeked => break peeked,
        }
    };
    match peeked {
        Ok(1) => {
            counted.3.first_byte.store(true, Ordering::Release);
            super::flood::reached(super::flood::Stage::FirstByte);
            if first[0] == 0xFE && shared.enable_status() && shared.config.enable_legacy_status {
                return serve_legacy(stream, &shared);
            }
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            return Err(horizon_protocol::Error::timed_out().to_string());
        }
        _ => {}
    }
    // A peer that stops reading (a frozen game, a dropped network) would otherwise hold
    // its writer in a full send buffer for good, or until TCP gives up minutes later, and
    // its thread and its place among the server's connections with it.
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let c = Connection::from_stream(stream).map_err(e)?;
    serve_connection(c, address, shared, Some(counted))
}

/// How long one write may wait on a peer that reads nothing: as long as a read may wait.
const WRITE_TIMEOUT: Duration = READ_TIMEOUT;

/// The address a memory connection logs in from: no network peer has port 0.
pub const MEMORY_ADDRESS: std::net::SocketAddr = std::net::SocketAddr::V4(
    std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 0),
);

/// `ServerConnectionListener.startMemoryChannel`: an integrated server's
/// own player, over one end of an in-memory pipe.
pub fn serve_local(
    pipe: horizon_protocol::connection::Pipe,
    shared: Arc<Shared>,
) -> Result<(), String> {
    serve_connection(Connection::local(pipe), MEMORY_ADDRESS, shared, None)
}

fn serve_connection(
    mut c: Connection,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: Option<super::Counted>,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    c.reader.set_read_timeout(Some(LOGIN_TIMEOUT)).map_err(e)?;
    let (id, payload) = c.recv().map_err(|err| {
        // Whatever the peek saw: a byte read means the socket wasn't silent.
        if c.reader.counters.bytes_in.load(Ordering::Relaxed) > 0 {
            super::flood::reached(super::flood::Stage::FirstByte);
        }
        e(err)
    })?;
    super::flood::reached(super::flood::Stage::Login);
    // Proxy forwarding carries data after the host (for example Floodgate's).
    let forwarding = shared.config.forwarding_secret.is_some()
        && shared.config.online.is_none()
        && !c.is_memory();
    let intention = if forwarding {
        handshake::decode_intention(id, &payload, handshake::PROXY_HOST_LIMIT).map_err(e)?
    } else {
        match handshake::Serverbound::decode(id, &payload).map_err(e)? {
            handshake::Serverbound::Intention(i) => i,
            _ => return Err("expected a handshake".into()),
        }
    };
    // allowed-connection-ids (26.4): an empty list leaves every peer alone; otherwise
    // the intention's host query must carry a listed `_id`. Status closes without a
    // reply, as with enable-status off; login and transfer get a disconnect.
    if !connection_id_allowed(&shared, &intention.host) {
        if matches!(intention.intent, handshake::LOGIN | handshake::TRANSFER) {
            login_disconnect(&mut c, &translatable("multiplayer.disconnect.generic", &[]));
        }
        return Ok(());
    }
    match intention.intent {
        // ServerHandshakePacketListenerImpl: a server that does not reply
        // to status requests closes the connection.
        handshake::STATUS if !shared.enable_status() => Ok(()),
        handshake::STATUS => {
            let host = typed_address(&intention, c.is_memory())
                .map(|(host, _)| host.to_string())
                .unwrap_or_default();
            let address = (!c.is_memory()).then_some(address.ip());
            serve_status(&mut c, &shared, intention.protocol, address, &host)
        }
        handshake::TRANSFER if !shared.accepts_transfers() => {
            login_disconnect(
                &mut c,
                &translatable("multiplayer.disconnect.transfers_disabled", &[]),
            );
            Ok(())
        }
        handshake::LOGIN | handshake::TRANSFER => {
            // `player_handshake`: the mods read, rewrite or refuse the handshake before the login.
            let mut intention = intention;
            match shared.handshake.pass(
                (!c.is_memory()).then_some(address.ip()),
                &intention.host,
                intention.port,
                intention.protocol,
                super::handshake_gate::WAIT,
                || translatable("multiplayer.disconnect.generic", &[]),
            ) {
                Ok(host) => intention.host = host,
                Err(reason) => {
                    login_disconnect(&mut c, &reason);
                    return Ok(());
                }
            }
            if let Some(version) = older_client(&shared, intention.protocol) {
                c.serve_older(version);
            } else if intention.protocol != PROTOCOL_VERSION {
                let key = if intention.protocol < 754 {
                    "multiplayer.disconnect.outdated_client"
                } else {
                    "multiplayer.disconnect.incompatible"
                };
                let json = format!(
                    "{{\"translate\":\"{key}\",\"with\":[\"{}\"]}}",
                    horizon_protocol::GAME_VERSION
                );
                let _ = c.send(
                    &login::Clientbound::Disconnect(login::Disconnect { reason_json: json })
                        .encode(),
                );
                return Ok(());
            }
            let typed = typed_address(&intention, c.is_memory());
            serve_login(c, address, intention.protocol, typed, &shared, counted)
        }
        other => Err(format!("unknown intent {other}")),
    }
}

/// The host and port a client typed (`ClientIntentionPacket`), the host cut at its first NUL,
/// where a proxy appends its own data (Floodgate's, Forge's marker). None for a memory
/// connection, whose client typed nothing, and for an empty host.
fn typed_address(intention: &handshake::Intention, memory: bool) -> Option<(Arc<str>, u16)> {
    let host = intention.host.split('\0').next().unwrap_or_default();
    (!memory && !host.is_empty()).then(|| (host.into(), intention.port))
}

/// The older release a client's handshake states, when this server lets it join
/// (`horizon-accept-older-clients`): 26.3 down to 1.20.5. The client-direction adapter
/// also knows older releases whose server-direction layouts are not implemented.
fn older_client(
    shared: &Shared,
    protocol: i32,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    translatable_client(protocol).filter(|_| shared.config.accept_older_clients)
}

/// The older release of `protocol`, when a client of it can be translated for.
fn translatable_client(protocol: i32) -> Option<horizon_protocol::adapter::ServerVersion> {
    use horizon_protocol::adapter::ServerVersion;
    ServerVersion::from_protocol(protocol).filter(|version| {
        version.at_most(ServerVersion::V26_4) && !version.at_most(ServerVersion::V1_20_3)
    })
}

fn serve_status(
    c: &mut Connection,
    shared: &Shared,
    protocol: i32,
    address: Option<std::net::IpAddr>,
    virtual_host: &str,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let mut requested = false;
    loop {
        let (id, payload) = c.recv().map_err(e)?;
        match status::Serverbound::decode(id, &payload).map_err(e)? {
            // ServerStatusPacketListenerImpl: a second request disconnects.
            status::Serverbound::StatusRequest(_) if requested => return Ok(()),
            status::Serverbound::StatusRequest(_) => {
                requested = true;
                // A client this server lets join is told its own protocol, so its list shows it joinable.
                let shown = match older_client(shared, protocol) {
                    Some(_) => protocol,
                    None => PROTOCOL_VERSION,
                };
                // The mods may change the answer, or cancel it: the connection then closes.
                let Some(json) = shared.status_for(protocol, shown, address, virtual_host) else {
                    return Ok(());
                };
                c.send(
                    &status::Clientbound::StatusResponse(status::StatusResponse { json }).encode(),
                )
                .map_err(e)?;
                // The list got its entry: what the ping came for, however it ends now.
                super::flood::reached(super::flood::Stage::Answered);
            }
            status::Serverbound::PingRequest(p) => {
                c.send(&status::Clientbound::PongResponse(p).encode())
                    .map_err(e)?;
                return Ok(());
            }
            status::Serverbound::Unknown(..) => return Ok(()),
        }
    }
}

/// ServerLoginPacketListenerImpl.getUserName: the name and the address
/// (Connection.getLoggableAddress, `/ip:port` as InetSocketAddress prints it).
fn user_name(name: &str, address: std::net::SocketAddr, log: &super::NetLog) -> String {
    if log.log_ips {
        format!("{name} (/{address})")
    } else {
        format!("{name} (<ip address withheld>)")
    }
}

/// ServerLoginPacketListenerImpl.disconnect: log the reason's text and send
/// it. Returns the text, for the "lost connection" line that follows.
fn refuse(
    c: &mut Connection,
    shared: &Shared,
    thread: &str,
    user: &str,
    reason: &horizon_core::nbt::Tag,
) -> String {
    let text = log_disconnect(shared, thread, user, reason);
    login_disconnect(c, reason);
    text
}

/// The "Disconnecting" log line of a refusal; returns the reason's text.
fn log_disconnect(
    shared: &Shared,
    thread: &str,
    user: &str,
    reason: &horizon_core::nbt::Tag,
) -> String {
    let text = shared
        .config
        .log
        .as_ref()
        .map(|log| horizon_protocol::text::plain(reason, &log.lang))
        .unwrap_or_default();
    if let Some(log) = &shared.config.log {
        (log.write)(thread, "INFO", &format!("Disconnecting {user}: {text}"));
    }
    text
}

/// ServerCommonPacketListenerImpl.handleCookieResponse in the configuration state: this server
/// sends no cookie request there, so an answer is unexpected (DISCONNECT_UNEXPECTED_QUERY) and
/// ends the connection with a configuration disconnect.
fn refuse_cookie_in_configuration(
    c: &mut ConfigIo<'_>,
    shared: &Shared,
    user: &str,
) -> Result<Option<Parts>, String> {
    let reason = translatable("multiplayer.disconnect.unexpected_query_response", &[]);
    let text = log_disconnect(shared, "Server thread", user, &reason);
    // Through ConfigIo: with a payload manifest the queued writer owns the socket.
    c.disconnect(reason);
    lost(shared, user, &text);
    Ok(None)
}

/// ServerLoginPacketListenerImpl.onDisconnect, once the server thread sees
/// the connection closed: by a refusal, or by the client ("Disconnected").
fn lost(shared: &Shared, user: &str, text: &str) {
    // Some of `text` comes from the client (its mod list): one log line, whatever it holds.
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if let Some(log) = &shared.config.log {
        (log.write)(
            "Server thread",
            "INFO",
            &format!("{user} lost connection: {text}"),
        );
    }
}

/// UNIQUE_THREAD_ID: the User Authenticator threads are numbered from 1.
static AUTHENTICATORS: AtomicU32 = AtomicU32::new(0);

/// ServerLoginPacketListenerImpl.handleKey and the User Authenticator
/// thread: check the client's answer to the encryption request, encrypt the
/// connection, and ask the session service whether the player joined with
/// this server's hash. The profile, or the text of the refusal.
fn authenticate(
    c: &mut Connection,
    shared: &Shared,
    online: &super::OnlineMode,
    name: &str,
    address: std::net::SocketAddr,
    user: &str,
) -> Result<Result<(u128, Vec<login::Property>), String>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let (digest, session) = match c.older_client().filter(|v| !v.is_pinned_layout()) {
        // A client before 26.4 still logs in with RSA, encrypted as soon as its key arrives.
        Some(version) => (
            horizon_protocol::login_server::legacy_key_exchange(c, online.legacy_key(), version)?,
            None,
        ),
        None => {
            let session = horizon_protocol::login_server::key_exchange(
                c,
                &online.key,
                &online.public_der,
                name,
            )
            .map_err(|_| "Protocol error".to_owned())?;
            // ServerboundKeyPacket: the client proved it derived the same session keys.
            (session.authentication_digest(), Some(session))
        }
    };
    let thread = format!(
        "User Authenticator #{}",
        AUTHENTICATORS.fetch_add(1, Ordering::Relaxed) + 1
    );
    let log = |level: &str, line: &str| {
        if let Some(log) = &shared.config.log {
            (log.write)(&thread, level, line);
        }
    };
    let ip = online.prevent_proxy.then(|| address.ip());
    // Vanilla verifies the signature and runs `hasJoinedServer` before sending
    // `ApplyOptions`: a refused login goes out unencrypted.
    let profile = match crate::auth::has_joined(name, &digest, ip) {
        Ok(Some(profile)) => {
            log(
                "INFO",
                &format!("UUID of player {name} is {}", uuid_string(profile.uuid)),
            );
            profile
        }
        Ok(None) => {
            super::flood::reached(super::flood::Stage::VerifyFailed);
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.unverified_username", &[]),
            );
            log(
                "ERROR",
                &format!("Username '{name}' tried to join with an invalid session"),
            );
            return Ok(Err(text));
        }
        Err(_) => {
            super::flood::reached(super::flood::Stage::VerifyUnavailable);
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.authservers_down", &[]),
            );
            log(
                "ERROR",
                "Couldn't verify username because servers are unavailable",
            );
            return Ok(Err(text));
        }
    };
    // The encryption switch is acknowledged before either side uses it.
    if let Some(session) = &session {
        horizon_protocol::login_server::apply_encryption(c, session).map_err(e)?;
    }
    Ok(Ok((profile.uuid, profile.properties)))
}

/// The profile property limits the login success keeps (`ExtraCodecs.GAME_PROFILE_PROPERTIES`):
/// 16 properties, names of 64 UTF-16 units, values of 32767 and signatures of 1024.
const MAX_LOGIN_PROPERTIES: usize = 16;
const MAX_LOGIN_PROPERTY_NAME: usize = 64;
const MAX_LOGIN_PROPERTY_VALUE: usize = 32767;
const MAX_LOGIN_PROPERTY_SIGNATURE: usize = 1024;

/// A string's length in UTF-16 code units, what the profile's wire limits count.
fn utf16_units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The login's own properties as the mod API's, for `player_login_profile`.
fn api_profile_properties(properties: &[login::Property]) -> Vec<mod_api::ProfileProperty> {
    properties
        .iter()
        .map(|property| {
            mod_api::ProfileProperty::new(
                property.name.clone(),
                property.value.clone(),
                property.signature.clone(),
            )
        })
        .collect()
}

/// The properties a `player_login_profile` listener left, as the login's own, or None when the
/// list is past the profile's wire limits: the login's own properties are sent then.
fn login_profile_properties(
    changed: Vec<mod_api::ProfileProperty>,
) -> Option<Vec<login::Property>> {
    if changed.len() > MAX_LOGIN_PROPERTIES {
        return None;
    }
    changed
        .into_iter()
        .map(|property| {
            if property.name.is_empty()
                || utf16_units(&property.name) > MAX_LOGIN_PROPERTY_NAME
                || utf16_units(&property.value) > MAX_LOGIN_PROPERTY_VALUE
                || property
                    .signature
                    .as_deref()
                    .is_some_and(|signature| utf16_units(signature) > MAX_LOGIN_PROPERTY_SIGNATURE)
            {
                return None;
            }
            Some(login::Property {
                name: property.name,
                value: property.value,
                signature: property.signature,
            })
        })
        .collect()
}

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

/// Whether a mod turns away the socket just accepted from `ip`. One atomic load, and nothing
/// allocated, when none listens.
pub(super) fn refused_on_accept(ip: std::net::IpAddr) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::ConnectionAccepted) {
        return false;
    }
    let mut cancel = false;
    native_connection_accepted(&ip.to_string(), &mut cancel);
    cancel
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

/// The disconnect reason, when a mod refuses the login that sent this Login Start.
fn refused_at_login_start(
    address: Option<std::net::IpAddr>,
    name: &str,
    protocol: i32,
    host: &str,
) -> Option<horizon_core::nbt::Tag> {
    if !mod_api::__private::listened(mod_api::HookId::PlayerLoginStart) {
        return None;
    }
    let address = address.map(|ip| ip.to_string()).unwrap_or_default();
    let (mut cancel, mut reason) = (false, None);
    native_player_login_start(&address, name, protocol, host, &mut cancel, &mut reason);
    cancel.then(|| match reason {
        Some(text) => crate::lan::data::component_nbt(&text.component()),
        None => translatable("multiplayer.disconnect.generic", &[]),
    })
}

/// Holds an admitted login's uuid until the login reaches play. Dropping it while armed releases
/// the uuid, including while a panic unwinds.
struct Admission<'a> {
    shared: &'a Shared,
    uuid: u128,
    armed: bool,
}

impl<'a> Admission<'a> {
    fn new(shared: &'a Shared, uuid: u128) -> Self {
        Self {
            shared,
            uuid,
            armed: true,
        }
    }

    /// The login reached play, whose connection releases the uuid when it closes.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.shared.release(self.uuid);
        }
    }
}

fn serve_login(
    mut c: Connection,
    address: std::net::SocketAddr,
    protocol: i32,
    typed: Option<(Arc<str>, u16)>,
    shared: &Arc<Shared>,
    counted: Option<super::Counted>,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let (id, payload) = c.recv().map_err(e)?;
    let hello = match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::Hello(h) => h,
        _ => return Err("expected a login hello".into()),
    };
    if !valid_name(&hello.name) {
        // handleHello's validState throws; Connection.exceptionCaught sends the
        // exception as the login disconnect.
        login_disconnect(
            &mut c,
            &translatable(
                "disconnect.genericReason",
                &[
                    "Internal Exception: java.lang.IllegalStateException: Invalid characters in username",
                ],
            ),
        );
        return Ok(());
    }
    // `player_login_start`: the mods refuse a login before it costs a Mojang lookup.
    if let Some(reason) = refused_at_login_start(
        (!c.is_memory()).then_some(address.ip()),
        &hello.name,
        protocol,
        typed.as_ref().map_or("", |(host, _)| host),
    ) {
        login_disconnect(&mut c, &reason);
        return Ok(());
    }
    let (mut name, mut address) = (hello.name.clone(), address);
    let user_of = |name: &str, address| {
        shared
            .config
            .log
            .as_ref()
            .map(|log| user_name(name, address, log))
            .unwrap_or_default()
    };
    let mut user = user_of(&name, address);
    // The older release of a client the proxy in front translates for.
    let mut behind_proxy = None;
    // handleHello: online mode authenticates first; offline mode, and the
    // integrated server's own player through memory, derive the profile
    // from the name. Behind a Velocity proxy (forwarding.secret) the proxy has
    // authenticated the player and the profile is the one it forwards.
    let online = shared.config.online.as_ref().filter(|_| !c.is_memory());
    let forwarding = shared
        .config
        .forwarding_secret
        .as_deref()
        .filter(|_| online.is_none() && !c.is_memory());
    // `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
    // (the name matches `getSingleplayerProfile`) logs in as that profile — the account's
    // UUID — never as an offline profile made from the name. Every other memory player
    // (a splitscreen seat) stays offline; a LAN guest could not own the name in online
    // mode, and this keeps an offline host's name from being taken over a memory room.
    let singleplayer = shared
        .config
        .singleplayer_profile
        .as_ref()
        .filter(|(owner_name, _)| c.is_memory() && hello.name.eq_ignore_ascii_case(owner_name))
        .map(|(owner_name, uuid)| (owner_name.clone(), *uuid));
    let (uuid, mut properties) = match (online, forwarding) {
        (Some(online), _) => {
            match authenticate(&mut c, shared, online, &hello.name, address, &user) {
                Ok(Ok(profile)) => {
                    if let Some(counted) = &counted {
                        shared.verified(counted);
                    }
                    profile
                }
                Ok(Err(refused)) => {
                    lost(shared, &user, &refused);
                    return Ok(());
                }
                Err(err) => {
                    lost(shared, &user, "Disconnected");
                    return Err(err);
                }
            }
        }
        (None, Some(secret)) => match forward(&mut c, secret) {
            Ok(Ok(forwarded)) => {
                (name, address) = (
                    forwarded.name,
                    std::net::SocketAddr::new(forwarded.address, address.port()),
                );
                user = user_of(&name, address);
                // Whatever this game's own `accept_older_clients` says: the proxy read its setting when it
                // started, and has let the client in and translates for it already.
                behind_proxy = forwarded.client_protocol.and_then(translatable_client);
                (forwarded.uuid, forwarded.properties)
            }
            Ok(Err(reason)) => {
                let text = "This server is behind a proxy: join through the proxy.";
                let json = format!("{{\"text\":\"{text}\"}}");
                let _ = c.send(
                    &login::Clientbound::Disconnect(login::Disconnect { reason_json: json })
                        .encode(),
                );
                if let Some(log) = &shared.config.log {
                    (log.write)(
                        "Server thread",
                        "WARN",
                        &format!("Refused {user}: {reason}"),
                    );
                }
                lost(shared, &user, text);
                return Ok(());
            }
            Err(err) => {
                lost(shared, &user, "Disconnected");
                return Err(err);
            }
        },
        (None, None) => match singleplayer {
            Some((owner_name, owner_uuid)) => {
                name = owner_name;
                let properties = shared
                    .config
                    .owner_profile
                    .as_ref()
                    .map(|profile| profile.properties().to_vec())
                    .unwrap_or_default();
                (owner_uuid, properties)
            }
            None => (offline_uuid(&hello.name), Vec::new()),
        },
    };
    // verifyLoginAndFinishConnectionSetup: PlayerList.canPlayerLogin, then
    // duplicates and a full server.
    // The place, taken as the connection leaves the waiting list, in one step: a full server no
    // longer closes it to make room while it configures. Configuration's own limits end one
    // that stalls there.
    if let Some(reason) = shared.try_admit_counted(address, uuid, &name, counted.as_ref()) {
        let text = refuse(&mut c, shared, "Server thread", &user, &reason);
        lost(shared, &user, &text);
        return Ok(());
    }
    // Holds the admitted uuid until the login reaches play. A panic in a mod listener or in a
    // later login step drops it, which releases the uuid.
    let mut admitted = Admission::new(shared.as_ref(), uuid);
    // The mods may change the profile the login success carries, before it is sent: a skin mod
    // replaces the `textures` property here. A list past the profile limits keeps the login's own.
    if mod_api::__private::listened(mod_api::HookId::PlayerLoginProfile) {
        let mut changed = api_profile_properties(&properties);
        native_player_login_profile(uuid, &name, &mut changed);
        match login_profile_properties(changed) {
            Some(changed) => properties = changed,
            None => log::warn!(
                "Horizon: a mod's login profile for {name} is past the profile limits; keeping the login's own"
            ),
        }
    }
    // A player a proxy said would arrive (`player-expect`) uses the expectation up
    // here, as the login starts: one that ran out while the player was still in
    // configuration (a resource pack prompt) would otherwise make it an ordinary
    // login from this server's own file.
    let expected = shared.config.arrivals.as_ref().and_then(|table| {
        table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_until(uuid, std::time::Instant::now())
    });
    // A login that does not reach play (it failed in configuration) gives the
    // expectation back, so the proxy's next attempt is still expected.
    let put_back = || {
        if let (Some(deadline), Some(table)) = (expected, shared.config.arrivals.as_ref()) {
            table.lock().unwrap_or_else(|e| e.into_inner()).put_back(
                uuid,
                deadline,
                std::time::Instant::now(),
            );
        }
    };
    let result = login_and_configure(
        &mut c,
        shared,
        (uuid, &name, &user),
        properties,
        behind_proxy,
    );
    match result {
        Ok(Some(parts)) => {
            // Asked while the admission still releases the uuid if the mod's factory panics.
            let rewriter = super::clientbound_rewriter::clientbound_rewriter_for(uuid);
            admitted.disarm();
            play(
                c,
                shared,
                parts,
                rewriter,
                address,
                typed,
                counted,
                expected.is_some(),
            );
            Ok(())
        }
        Ok(None) => {
            put_back();
            Ok(())
        }
        Err(err) => {
            put_back();
            // ServerConfigurationPacketListenerImpl.onDisconnect.
            let profile = format!("{name} ({})", uuid_string(uuid));
            lost(shared, &profile, "Disconnected");
            Err(err)
        }
    }
}

/// Asks the proxy for the player's forwarded information (login plugin channel `velocity:player_info`) and
/// checks it against the shared secret. The outer error is the connection failing; the inner one is a refusal
/// (the client isn't a proxy, or signed with another secret), with the reason for the log.
fn forward(
    c: &mut Connection,
    secret: &[u8],
) -> Result<Result<forwarding::Forwarded, String>, String> {
    const TRANSACTION: i32 = 1;
    let e = |e: horizon_protocol::Error| e.to_string();
    c.send(
        &login::Clientbound::CustomQuery(login::CustomQuery {
            transaction: TRANSACTION,
            channel: forwarding::CHANNEL.into(),
            data: forwarding::request(),
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = c.recv().map_err(e)?;
    match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::CustomQueryAnswer(answer) if answer.transaction == TRANSACTION => {
            Ok(match answer.payload {
                Some(data) => forwarding::verify(secret, &data),
                None => Err("the client didn't answer the forwarding request".into()),
            })
        }
        _ => Err("unexpected packet during login".into()),
    }
}

struct Parts {
    payload_transport: Arc<Transport>,
    hidden_cauldron_kind: Option<i32>,
    uuid: u128,
    name: String,
    properties: Vec<login::Property>,
    info: ClientInformation,
    brand: String,
    client_build: Option<String>,
    /// The older release of a client the proxy in front translates for ([`ConnectionInfo::behind_proxy`]).
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
    datapack_offer: Option<Vec<u8>>,
    data_map_generation: u64,
    channels: super::config_payloads::EngineChannels,
}

fn login_and_configure(
    c: &mut Connection,
    shared: &Arc<Shared>,
    player: (u128, &str, &str),
    properties: Vec<login::Property>,
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
) -> Result<Option<Parts>, String> {
    let limits = *shared
        .configuration_limits
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // The place is taken already (`try_admit`): from here each step runs to a deadline, its
    // writes included, and the watch closes the connection when one passes.
    let mut watch = ConfigurationWatch::start(c, limits.automatic)?;
    #[cfg(windows)]
    watch.limit_writes(c)?;
    let result = configure(
        c,
        shared,
        player,
        properties,
        behind_proxy,
        limits,
        &mut watch,
    );
    if watch.finish() {
        return Err(horizon_protocol::Error::timed_out().to_string());
    }
    #[cfg(windows)]
    if matches!(result, Ok(Some(_))) {
        c.writer.clear_write_limit().map_err(|e| e.to_string())?;
    }
    result
}

fn configure(
    c: &mut Connection,
    shared: &Arc<Shared>,
    (uuid, name, user): (u128, &str, &str),
    properties: Vec<login::Property>,
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
    limits: ConfigurationLimits,
    watch: &mut ConfigurationWatch,
) -> Result<Option<Parts>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    // The steps the client completes by itself, its login acknowledgment first, share one
    // allowance: the watch holds them to it in wall time, and each read to what is left of it.
    let mut automatic = limits.automatic;
    // ServerLoginPacketListenerImpl: memory connections are not compressed.
    let threshold = shared.config.compression_threshold;
    let compress = threshold >= 0 && !c.is_memory();
    // A client before 26.4 compresses as soon as it is told the threshold, both ways.
    let legacy = c.older_client().is_some_and(|v| !v.is_pinned_layout());
    if compress {
        // ClientboundSetupCompressionPacket: the threshold is stored now and applied with the login
        // finished packet's options.
        c.send(
            &login::Clientbound::SetupCompression(login::SetupCompression { threshold }).encode(),
        )
        .map_err(e)?;
        if legacy {
            c.set_compression(threshold);
        }
        REMOTE_THRESHOLD.store(threshold, Ordering::Relaxed);
    }
    c.send(
        &login::Clientbound::LoginFinished(login::LoginFinished {
            profile: login::GameProfile {
                uuid,
                name: name.to_owned(),
                properties: properties.clone(),
            },
            session: uuid,
            options: if compress { OPTION_COMPRESSION } else { 0 },
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = recv_acknowledgment(c, &mut automatic)?;
    match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::LoginAcknowledged(_) => {}
        // handleCustomQueryPacket and handleCookieResponse: this server sends no query and no
        // cookie request here, so an answer is unexpected (DISCONNECT_UNEXPECTED_QUERY).
        login::Serverbound::CustomQueryAnswer(_) | login::Serverbound::CookieResponse(_) => {
            let reason = translatable("multiplayer.disconnect.unexpected_query_response", &[]);
            let text = refuse(c, shared, "Server thread", user, &reason);
            lost(shared, user, &text);
            return Ok(None);
        }
        _ => return Err("unexpected packet during login".into()),
    }
    // The acknowledgement itself is uncompressed; from here on both directions are.
    if compress && !legacy {
        c.set_compression(threshold);
    }
    c.reader.set_read_timeout(Some(READ_TIMEOUT)).map_err(e)?;
    super::flood::reached(super::flood::Stage::Configuration);
    // Configuration.
    let payload_transport = Transport::new(shared.payload_local.clone(), Side::Server);
    let mut config_io =
        ConfigIo::new(c, payload_transport.clone(), shared.events.clone()).map_err(e)?;
    let c = &mut config_io;
    let sync_data = shared.sync();
    let sync: &SyncData = &sync_data;
    let send = |c: &mut ConfigIo<'_>, p: cfg::Clientbound| {
        if let cfg::Clientbound::Disconnect(packet) = p {
            c.disconnect(packet.reason);
            return Ok(());
        }
        p.try_encode().and_then(|body| c.send(&body)).map_err(e)
    };
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: {
                let mut w = horizon_protocol::buf::Writer::new();
                // MinecraftServer.getServerModName: "vanilla" there; a modded
                // server names itself, and Horizon's says "horizon", as its client does.
                w.string("horizon");
                w.data
            },
        }),
    )?;
    // ServerConfigurationPacketListenerImpl.startConfiguration: links, only
    // when there are any (MinecraftServer.serverLinks is empty elsewhere).
    if !shared.config.server_links.is_empty() {
        send(
            c,
            cfg::Clientbound::ServerLinks(cfg::ServerLinks {
                links: shared.config.server_links.clone(),
            }),
        )?;
    }
    send(
        c,
        cfg::Clientbound::UpdateEnabledFeatures(cfg::UpdateEnabledFeatures {
            features: sync.features.clone(),
        }),
    )?;
    let mut payload_negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
        payload_transport.local.manifest.clone(),
    );
    // This build's name goes first, so a Horizon client can name it if the negotiation fails
    // (crate::build_mismatch). A vanilla client discards it, as it discards the Query.
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: crate::build_mismatch::CHANNEL.into(),
            data: crate::build_mismatch::encode(&crate::build_mismatch::this_build()),
        }),
    )?;
    // Query must precede known packs even for empty installations: a client
    // answers it before its pack reply, so the barrier cannot overtake its Offer.
    send_payload_control(c, horizon_protocol::payload_negotiation::Control::Query)?;
    // Horizon clients announce their list after recognizing our brand, before
    // answering known packs. That reply orders the announcement without a ping.
    let server_mods = horizon_protocol::mod_list::local();
    let mut client_mods = Vec::new();
    let mut datapack_offer = None;
    let core = KnownPack {
        namespace: CORE_PACK.0.into(),
        id: CORE_PACK.1.into(),
        version: CORE_PACK.2.into(),
    };
    send(
        c,
        cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks {
            packs: vec![core.clone()],
        }),
    )?;
    let mut info = ClientInformation::new(10);
    // Empty until the client names itself, as `PlayerRef::client_brand` says.
    let mut brand = String::new();
    let known_pack = loop {
        let (id, payload) = recv_within(c, &mut automatic)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::ClientInformation(i) => info = i,
            cfg::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand" => {
                brand = horizon_protocol::buf::Reader::new(&p.data)
                    .string(32767)
                    .unwrap_or(brand);
                if brand == "horizon" {
                    // The query was already sent before known packs.
                    let _ = payload_negotiation.require_protocol();
                    send(
                        c,
                        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                            channel: horizon_protocol::mod_list::CHANNEL.into(),
                            data: horizon_protocol::mod_list::encode(&server_mods),
                        }),
                    )?;
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == horizon_protocol::mod_list::CHANNEL =>
            {
                match horizon_protocol::mod_list::decode(&p.data) {
                    Ok(list) => client_mods = list,
                    Err(error) => {
                        let text = mod_list_unreadable(&error);
                        let reason = super::data::component_nbt(&text.component());
                        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
                        lost(
                            shared,
                            &format!("{name} ({})", uuid_string(uuid)),
                            &text.plain(),
                        );
                        return Ok(None);
                    }
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == horizon_protocol::mod_list::VANILLA_CHANNEL =>
            {
                // Vanilla's diagnostic mirror: decoded and logged, never a
                // gate. A malformed send is logged and ignored so the join
                // continues; the horizon channel above stays authoritative.
                match horizon_protocol::mod_list::decode_vanilla(&p.data) {
                    Ok(entries) if !entries.is_empty() => {
                        if let Some(log) = &shared.config.log {
                            let line = format!(
                                "{name} sent minecraft:mod_list with {} entries: {}",
                                entries.len(),
                                vanilla_mod_list_summary(&entries)
                            );
                            (log.write)("Server thread", "INFO", &line);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if let Some(log) = &shared.config.log {
                            let line =
                                format!("{name} sent an unreadable minecraft:mod_list ({error})");
                            (log.write)("Server thread", "WARN", &line);
                        }
                    }
                }
            }
            cfg::Serverbound::CustomPayload(p)
                if p.channel == crate::datapack_net::OFFER_CHANNEL =>
            {
                datapack_offer = Some(p.data);
            }
            cfg::Serverbound::SelectKnownPacks(p) => {
                // A Horizon client that never answered predates the negotiation.
                if let Err(error) = payload_negotiation.finish_without_offer() {
                    return Err(negotiation_disconnect(c, &payload_negotiation, error));
                }
                if payload_transport.epoch().is_none()
                    && let Err(error) = payload_transport.accept_negotiated(
                        payload_negotiation.accepted().unwrap_or_default(),
                        payload_negotiation.peer_negotiated(),
                    )
                {
                    return Err(payload_disconnect(c, error));
                }
                break p.packs == vec![core.clone()];
            }
            cfg::Serverbound::CookieResponse(_) => {
                return refuse_cookie_in_configuration(c, shared, user);
            }
            _ => {}
        }
    };
    // An older client's packet ids are translated, not yet what is inside them (#10404): the registry data,
    // tags and play packets would reach it in 26.3's ids and layouts, so it is turned away before them.
    if let Some(version) = c.older_client().filter(|v| !v.is_pinned_layout())
        && !shared.config.older_clients_play
    {
        let text = super::OLDER_CLIENTS_UNFINISHED;
        let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text));
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        if let Some(log) = &shared.config.log {
            let line = format!(
                "Disconnecting {name}: its client is on protocol {} ({text})",
                version.protocol()
            );
            (log.write)("Server thread", "INFO", &line);
        }
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), text);
        return Ok(None);
    }
    // A Horizon client hears that this server runs its mods' quiet commands
    // (horizon_protocol::quiet); a vanilla one is told nothing.
    if brand == "horizon" {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: horizon_protocol::quiet::CHANNEL.into(),
                data: Vec::new(),
            }),
        )?;
        // Advertise private custom-book synchronization independently of mod registration.
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: horizon_protocol::custom_book::CHANNEL.into(),
                data: horizon_protocol::custom_book::CAPABILITY.to_vec(),
            }),
        )?;
        c.ask_viewed_levels().map_err(e)?;
        c.ask_menu_extra_rev().map_err(e)?;
        if !c.is_memory()
            && let Some(world) = shared.chunk_refs.world(uuid)
        {
            c.ask_chunk_ref(world).map_err(e)?;
        }
    }
    // And how far it samples far terrain for it (crate::lod_net).
    if brand == "horizon" && shared.config.lod_distance > 0 {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::lod_net::CHANNEL.into(),
                data: crate::lod_net::Offer::new(shared.config.lod_distance).encode(),
            }),
        )?;
    }
    let difference = horizon_protocol::mod_list::compare(&server_mods, &client_mods);
    if !difference.is_empty() {
        let text = mod_mismatch(&difference);
        let reason = super::data::component_nbt(&text.component());
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(
            shared,
            &format!("{name} ({})", uuid_string(uuid)),
            &text.plain(),
        );
        return Ok(None);
    }
    // Custom component, statistic and potion IDs need Horizon's registry check.
    // Operators may require Horizon clients without either extension.
    if brand != "horizon"
        && (shared.config.horizon_clients_only
            // A mod registered items, blocks, effects or other content.
            || sync.content_identity.is_some()
            || crate::content_identity::requires_horizon())
    {
        let text = if shared.config.horizon_clients_only {
            super::HORIZON_CLIENTS_ONLY_REASON
        } else {
            crate::content_identity::NEEDS_HORIZON
        };
        let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text));
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        if let Some(log) = &shared.config.log {
            let line =
                format!("Disconnecting {name}: its client is \"{brand}\", not Horizon ({text})");
            (log.write)("Server thread", "INFO", &line);
        }
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), text);
        return Ok(None);
    }
    if brand == "horizon"
        && let Some(hash) = sync.content_identity
    {
        send(
            c,
            cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: crate::content_identity::CHANNEL.into(),
                data: hash.to_vec(),
            }),
        )?;
        send(c, cfg::Clientbound::Ping(cfg::Ping { id: 0 }))?;
        let mut content_match = false;
        loop {
            let (id, payload) = recv_within(c, &mut automatic)?;
            let Some(packet) = receive_configuration(
                c,
                id,
                &payload,
                &payload_transport,
                &mut payload_negotiation,
            )?
            else {
                continue;
            };
            match packet {
                cfg::Serverbound::CustomPayload(p)
                    if p.channel == crate::content_identity::CHANNEL =>
                {
                    content_match = crate::content_identity::decode_payload(&p.data)
                        .map_err(|error| error.to_string())?
                        == Some(hash);
                }
                cfg::Serverbound::Pong(p) if p.id == 0 => break,
                cfg::Serverbound::ClientInformation(i) => info = i,
                cfg::Serverbound::CookieResponse(_) => {
                    return refuse_cookie_in_configuration(c, shared, user);
                }
                cfg::Serverbound::SelectKnownPacks(_) => return Err(UNEXPECTED_TASK.into()),
                _ => {}
            }
        }
        if !content_match {
            let reason = horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(
                crate::content_identity::MISMATCH,
            ));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(
                shared,
                &format!("{name} ({})", uuid_string(uuid)),
                crate::content_identity::MISMATCH,
            );
            return Ok(None);
        }
    }
    // The mods' datapack registries this client has, or the reason it cannot play (arismoko/horizon#811).
    match crate::datapack_net::server_step(brand == "horizon", datapack_offer.as_deref()) {
        crate::datapack_net::Step::Nothing => {}
        crate::datapack_net::Step::Send(data) => {
            for data in crate::datapack_net::chunks(&data)? {
                send(
                    c,
                    cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::datapack_net::CHANNEL.into(),
                        data,
                    }),
                )?;
            }
        }
        crate::datapack_net::Step::Refuse(text) => {
            let reason =
                horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    let mut data_map_generation = 0;
    match crate::data_maps_net::server_step(brand == "horizon") {
        crate::data_maps_net::Step::Nothing => {}
        crate::data_maps_net::Step::Send(data) => {
            data_map_generation = data.generation;
            for data in crate::data_maps_net::chunks(&data.bytes)? {
                send(
                    c,
                    cfg::Clientbound::CustomPayload(cfg::CustomPayload {
                        channel: crate::data_maps_net::CHANNEL.into(),
                        data,
                    }),
                )?;
            }
        }
        crate::data_maps_net::Step::Refuse(text) => {
            let reason =
                horizon_core::nbt::Tag::String(horizon_core::nbt::JavaString::from(text.as_str()));
            let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
            lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
            return Ok(None);
        }
    }
    for packet in sync.registry_packets(known_pack, &shared.config.levels) {
        send(c, cfg::Clientbound::RegistryData(packet))?;
    }
    send(c, cfg::Clientbound::UpdateTags(sync.tags.clone()))?;
    // addOptionalTasks: the code of conduct task comes first.
    // A client before 1.21.9 has no such packet (its session drops it) and could never answer: it is skipped.
    // Behind a proxy that translates, the session that drops it is the proxy's.
    if let Some(text) =
        super::code_of_conduct::pick(&shared.config.code_of_conducts, &info.language)
        && c.older_client().or(behind_proxy).is_none_or(|version| {
            version
                .clientbound_id_down(
                    horizon_protocol::State::Configuration,
                    horizon_protocol::ids::configuration::clientbound::CODE_OF_CONDUCT,
                )
                .is_some()
        })
    {
        // The player's own time: the prompt's limit holds, not the automatic steps'.
        watch.pause(Some(limits.prompt));
        accept_code_of_conduct(
            c,
            text,
            &mut info,
            &payload_transport,
            &mut payload_negotiation,
            limits.prompt,
        )?;
        watch.resume();
    }
    let rejected = match &shared.config.resource_pack {
        Some(pack) => {
            // The answer, then the download and load: the reads hold each stage to its own
            // limit, the watch the offer to both.
            watch.pause(Some(limits.prompt + limits.pack_load));
            let rejected = offer_pack(
                c,
                pack,
                &mut info,
                &payload_transport,
                &mut payload_negotiation,
                limits,
            )?;
            watch.resume();
            rejected
        }
        None => None,
    };
    if let Some(rejected) = rejected {
        let (reason, text) = pack_rejected(shared, name, rejected);
        let _ = send(c, cfg::Clientbound::Disconnect(cfg::Disconnect { reason }));
        lost(shared, &format!("{name} ({})", uuid_string(uuid)), &text);
        return Ok(None);
    }
    // The server's own work holds no deadline.
    watch.pause(None);
    let ended = (payload_transport.epoch()).is_some_and(|epoch| !epoch.wait_main());
    watch.resume();
    if ended {
        return Err("configuration payload epoch ended".into());
    }
    send(c, cfg::Clientbound::FinishConfiguration(Empty))?;
    loop {
        let (id, payload) = recv_within(c, &mut automatic)?;
        let Some(packet) = receive_configuration(
            c,
            id,
            &payload,
            &payload_transport,
            &mut payload_negotiation,
        )?
        else {
            continue;
        };
        match packet {
            cfg::Serverbound::FinishConfiguration(_) => break,
            cfg::Serverbound::ClientInformation(i) => info = i,
            cfg::Serverbound::CookieResponse(_) => {
                return refuse_cookie_in_configuration(c, shared, user);
            }
            cfg::Serverbound::SelectKnownPacks(_) => return Err(UNEXPECTED_TASK.into()),
            _ => {}
        }
    }
    payload_transport.finish_configuration()?;
    let channels = std::mem::take(&mut c.channels);
    c.finish()?;
    let hidden_cauldron_kind = if brand == "horizon" && sync.content_identity.is_some() {
        None // the identity challenge had to pass before configuration could finish
    } else {
        use crate::block_entity_types::{WATER_CAULDRON, type_for};
        type_for(WATER_CAULDRON).and_then(|kind| sync.id("minecraft:block_entity_type", kind))
    };
    Ok(Some(Parts {
        channels,
        payload_transport,
        hidden_cauldron_kind,
        uuid,
        name: name.to_owned(),
        properties,
        info,
        brand,
        client_build: c.client_build.take(),
        behind_proxy,
        datapack_offer,
        data_map_generation,
    }))
}

/// The login acknowledgment, its wait taken from `left` as [`recv_within`] takes it: the reader's
/// deadline ends the wait however slowly the frame's bytes come. A plain read timeout would
/// restart with every byte while the login holds its place.
fn recv_acknowledgment(c: &mut Connection, left: &mut Duration) -> Result<(i32, Vec<u8>), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return c.recv().map_err(e);
    }
    if left.is_zero() {
        return Err(e(horizon_protocol::Error::timed_out()));
    }
    let start = Instant::now();
    c.reader
        .set_deadline(Some(start + *left), LOGIN_TIMEOUT)
        .map_err(e)?;
    let packet = c.recv();
    *left = left.saturating_sub(start.elapsed());
    let cleared = c.reader.set_deadline(None, LOGIN_TIMEOUT).map_err(e);
    let packet = packet.map_err(e)?;
    cleared?;
    Ok(packet)
}

/// The next packet of a configuration step the client completes by itself, its wait taken from
/// `left`, what is left of [`CONFIGURATION_LIMIT`]: the reader's deadline ends the wait then,
/// however slowly the frame's bytes come. The integrated server's own player, over memory, has no
/// limit.
fn recv_within(c: &mut ConfigIo<'_>, left: &mut Duration) -> Result<(i32, Vec<u8>), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return c.recv().map_err(e);
    }
    // Ended as a read timeout, so the flood report counts it as a configuration timeout.
    if left.is_zero() {
        return Err(e(horizon_protocol::Error::timed_out()));
    }
    let start = Instant::now();
    c.reader
        .set_deadline(Some(start + *left), READ_TIMEOUT)
        .map_err(e)?;
    let packet = c.recv();
    *left = left.saturating_sub(start.elapsed());
    let cleared = c.reader.set_deadline(None, READ_TIMEOUT).map_err(e);
    let packet = packet.map_err(e)?;
    cleared?;
    Ok(packet)
}

/// ServerboundResourcePackPacket.Action.DECLINED.
const PACK_DECLINED: i32 = 1;

fn mod_mismatch(difference: &horizon_protocol::mod_list::Difference) -> crate::text::Text {
    use crate::lang::Language;
    // Vanilla has no Horizon keys. Keep English fallbacks on the wire, while a
    // Horizon client resolves each component in its own selected language.
    let english = Language::load(&[], crate::lang::DEFAULT);
    let translated = |key: &str, args: &[Text]| {
        Text::translate_with_fallback(key, english.get(key).unwrap(), args)
    };
    let mut text = translated("horizon.mods.mismatch", &[]);
    for (key, names) in [
        ("horizon.mods.missing", &difference.missing),
        ("horizon.mods.extra", &difference.extra),
    ] {
        if !names.is_empty() {
            text = text
                .append("\n")
                .append(translated(key, &[Text::literal(names.join("\n"))]));
        }
    }
    for changed in &difference.changed {
        text = text.append("\n").append(translated(
            "horizon.mods.version",
            &[
                Text::literal(&changed.id),
                Text::literal(&changed.server),
                Text::literal(&changed.client),
            ],
        ));
    }
    text
}

/// A bounded flattening of a vanilla mod list for the server log, in
/// `ClientDebugInfo.print`'s spirit: the first entries with their properties,
/// then how many more there were. A client can send 8192 entries of 32
/// properties, and the log line stays a line.
fn vanilla_mod_list_summary(entries: &[horizon_protocol::mod_list::VanillaEntry]) -> String {
    let mut shown = String::new();
    for entry in entries.iter().take(8) {
        if !shown.is_empty() {
            shown.push_str(", ");
        }
        shown.push_str(&escape_log_field(&entry.id));
        if !entry.properties.is_empty() {
            let properties: Vec<String> = entry
                .properties
                .iter()
                .take(4)
                .map(|(key, value)| {
                    format!("{}={}", escape_log_field(key), escape_log_field(value))
                })
                .collect();
            shown.push_str(&format!("{{{}}}", properties.join(",")));
            if entry.properties.len() > 4 {
                shown.push_str(",…");
            }
        }
    }
    if entries.len() > 8 {
        shown.push_str(&format!(", +{} more", entries.len() - 8));
    }
    shown
}

fn escape_log_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

/// A mod list that breaks a cap is refused whole, never compared in part or
/// read as empty: like a mismatch, the reason reaches the client as a
/// configuration disconnect naming the decode error, and the join never
/// reaches play.
fn mod_list_unreadable(error: &horizon_protocol::Error) -> crate::text::Text {
    use crate::lang::Language;
    let english = Language::load(&[], crate::lang::DEFAULT);
    Text::translate_with_fallback(
        "horizon.mods.unreadable",
        english.get("horizon.mods.unreadable").unwrap(),
        &[Text::literal(error.to_string())],
    )
}

/// ServerCommonPacketListenerImpl.handleResourcePackResponse: a player who
/// declined the required pack is disconnected. The reason and its text.
fn pack_rejected(shared: &Shared, name: &str, pack: u128) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("multiplayer.requiredTexturePrompt.disconnect", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Disconnecting {name} due to resource pack {} rejection",
        uuid_string(pack)
    );
    (log.write)("Server thread", "INFO", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// RateKickingConnection: a player whose packets a second passed rate-limit
/// is disconnected ("disconnect.exceeded_packet_rate") with a WARN, as
/// vanilla's kick logs it.
/// The kick for a client whose packets wait past [`Undrained`]'s caps: the same message as the
/// hub's own inbox check, and a line in the log.
fn undrained_exceeded(shared: &Shared, name: &str) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line =
        format!("{name} sent more packets than the server handles before its tick took them");
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// A Horizon client that asked for far terrain past its limits, or in a form it never
/// sends (`lod_net::STRIKES`): the disconnect the tick used to give (`invalid_packet`).
fn far_terrain_exceeded(shared: &Shared, name: &str) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("multiplayer.disconnect.invalid_packet", &[]);
    let Some(log) = &shared.config.log else {
        // No log (`NetConfig::lan`'s default): no line to write, but the
        // kick event's reason still gets `Hub::english`'s fallback text,
        // as the old `Hub::kick` path gave it, not an empty string.
        return (
            reason.clone(),
            horizon_protocol::text::plain(&reason, &Default::default()),
        );
    };
    let line = format!("{name} broke the far terrain limits");
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

fn rate_exceeded(shared: &Shared, average: f32) -> (horizon_core::nbt::Tag, String) {
    let reason = translatable("disconnect.exceeded_packet_rate", &[]);
    let Some(log) = &shared.config.log else {
        return (reason, String::new());
    };
    let line = format!(
        "Player exceeded rate-limit (sent {} packets per second)",
        horizon_core::java_number::float_to_string(average)
    );
    (log.write)("Server thread", "WARN", &line);
    let text = horizon_protocol::text::plain(&reason, &log.lang);
    (reason, text)
}

/// ServerResourcePackConfigurationTask: offer the server's pack, then wait
/// for the client's final answer (`Action.isTerminal`: anything but
/// ACCEPTED or DOWNLOADED). The player may take a while to answer the
/// prompt, so the connection is kept alive meanwhile, as
/// ServerConfigurationPacketListenerImpl.tick does. The id of a required
/// pack the client declined, which disconnects it.
fn offer_pack(
    c: &mut ConfigIo<'_>,
    pack: &crate::server::properties::ResourcePackInfo,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limits: ConfigurationLimits,
) -> Result<Option<u128>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let push = cfg::ResourcePackPush {
        id: pack.id,
        url: pack.url.clone(),
        hash: pack.hash.clone(),
        required: pack.required,
        prompt: pack.prompt.as_ref().map(component_tag),
    };
    c.send(&cfg::Clientbound::ResourcePackPush(push).encode())
        .map_err(e)?;
    // The player's answer within the prompt's limit: a final one (declined, failed, loaded), or
    // the client's first progress (accepted, downloaded).
    let answer = wait_alive(
        c,
        transport,
        negotiation,
        limits.prompt,
        |packet| match packet {
            Ok(cfg::Serverbound::ResourcePack(r)) if matches!(r.action, 3 | 4) => Some(Ok(None)),
            Ok(cfg::Serverbound::ResourcePack(r)) => Some(Ok(Some(r))),
            Ok(cfg::Serverbound::ClientInformation(i)) => {
                *info = i;
                None
            }
            Ok(_) => None,
            Err(err) => Some(Err(err)),
        },
    )?;
    // Then the download and load, within their own limit from that first report: a later
    // progress report doesn't renew it.
    let last = match answer {
        Some(last) => last,
        None => wait_alive(
            c,
            transport,
            negotiation,
            limits.pack_load,
            |packet| match packet {
                Ok(cfg::Serverbound::ResourcePack(r)) if !matches!(r.action, 3 | 4) => Some(Ok(r)),
                Ok(cfg::Serverbound::ClientInformation(i)) => {
                    *info = i;
                    None
                }
                Ok(_) => None,
                Err(err) => Some(Err(err)),
            },
        )?,
    };
    let rejected = last.action == PACK_DECLINED && pack.required;
    Ok(rejected.then_some(last.id))
}

/// ServerCodeOfConductConfigurationTask: send the text, then wait for
/// ServerboundAcceptCodeOfConductPacket (`handleAcceptCodeOfConduct`),
/// keeping the connection alive while the player reads. Finishing the
/// configuration first is `finishCurrentTask` of the wrong task type, an
/// error that drops the connection.
pub(super) fn accept_code_of_conduct(
    c: &mut ConfigIo<'_>,
    text: &str,
    info: &mut ClientInformation,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limit: Duration,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    c.send(&cfg::Clientbound::CodeOfConduct(cfg::CodeOfConduct { text: text.into() }).encode())
        .map_err(e)?;
    wait_alive(c, transport, negotiation, limit, |packet| match packet {
        Ok(cfg::Serverbound::AcceptCodeOfConduct(_)) => Some(Ok(())),
        Ok(cfg::Serverbound::FinishConfiguration(_)) => Some(Err(UNEXPECTED_TASK.to_owned())),
        Ok(cfg::Serverbound::ClientInformation(i)) => {
            *info = i;
            None
        }
        Ok(_) => None,
        Err(err) => Some(Err(err)),
    })
}

/// Read configuration packets until `answer` has a result, sending a
/// keep-alive every `KEEP_ALIVE_EVERY` meanwhile
/// (ServerConfigurationPacketListenerImpl.tick), for at most `limit` over the
/// network: the reader's deadline ends a wait the player never answers.
/// ServerConfigurationPacketListenerImpl.finishCurrentTask of a task that is not the current one
/// throws, an error that drops the connection.
const UNEXPECTED_TASK: &str = "Unexpected configuration task";

/// handleSelectKnownPacks after the known packs were answered: its `finishCurrentTask` is of a
/// finished task. Dropping the connection also stops a client sending lists only to be decoded.
fn known_packs_answered(
    packet: Result<cfg::Serverbound, String>,
) -> Result<cfg::Serverbound, String> {
    match packet {
        Ok(cfg::Serverbound::SelectKnownPacks(_)) => Err(UNEXPECTED_TASK.to_owned()),
        packet => packet,
    }
}

fn wait_alive<T>(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    limit: Duration,
    answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    if c.is_memory() {
        return wait_alive_unbounded(c, transport, negotiation, answer);
    }
    c.reader
        .set_deadline(Some(Instant::now() + limit), READ_TIMEOUT)
        .map_err(e)?;
    let result = wait_alive_unbounded(c, transport, negotiation, answer);
    let cleared = c.reader.set_deadline(None, READ_TIMEOUT).map_err(e);
    let result = result?;
    cleared?;
    Ok(result)
}

/// [`wait_alive`]'s reads, with whatever deadline the reader has.
fn wait_alive_unbounded<T>(
    c: &mut ConfigIo<'_>,
    transport: &Transport,
    negotiation: &mut horizon_protocol::payload_negotiation::Negotiation,
    mut answer: impl FnMut(Result<cfg::Serverbound, String>) -> Option<Result<T, String>>,
) -> Result<T, String> {
    if let Some(sender) = c.sender.clone() {
        return std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    if sender
                        .send_packet(&cfg::Clientbound::KeepAlive(cfg::KeepAlive { id }).encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = loop {
                let (id, payload) = match c.recv() {
                    Ok(packet) => packet,
                    Err(e) => break Err(e.to_string()),
                };
                let packet = match receive_configuration(c, id, &payload, transport, negotiation) {
                    Ok(Some(packet)) => Ok(packet),
                    Ok(None) => continue,
                    Err(e) => Err(e),
                };
                if let Some(result) = answer(known_packs_answered(packet)) {
                    break result;
                }
            };
            drop(stop);
            result
        });
    }
    // The engine's channels and client build live on ConfigIo, which the wait below borrows as a
    // plain connection.
    let mut channels = std::mem::take(&mut c.channels);
    let mut client_build = c.client_build.take();
    let result = {
        let connection = &mut **c;
        let writer = Mutex::new(&mut connection.writer);
        let mut sink = LockedConfigSink {
            writer: &writer,
            channels: &mut channels,
            client_build: &mut client_build,
        };
        std::thread::scope(|scope| {
            let (stop, stopped) = channel::<()>();
            let keep_writer = &writer;
            scope.spawn(move || {
                let start = Instant::now();
                while stopped.recv_timeout(KEEP_ALIVE_EVERY) == Err(RecvTimeoutError::Timeout) {
                    let id = i64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                    let keep_alive = cfg::Clientbound::KeepAlive(cfg::KeepAlive { id });
                    if keep_writer
                        .lock()
                        .unwrap()
                        .send(&keep_alive.encode())
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let result = loop {
                let (id, payload) = match connection.reader.recv() {
                    Ok(packet) => packet,
                    Err(err) => break Err(err.to_string()),
                };
                let packet =
                    match receive_configuration(&mut sink, id, &payload, transport, negotiation) {
                        Ok(Some(packet)) => Ok(packet),
                        Ok(None) => continue,
                        Err(e) => Err(e),
                    };
                if let Some(result) = answer(known_packs_answered(packet)) {
                    break result;
                }
            };
            drop(stop);
            result
        })
    };
    c.channels = channels;
    c.client_build = client_build;
    result
}

fn play(
    c: Connection,
    shared: &Arc<Shared>,
    parts: Parts,
    rewriter: Option<Arc<dyn horizon_protocol::connection::ClientboundRewriter>>,
    address: std::net::SocketAddr,
    typed: Option<(Arc<str>, u16)>,
    counted: Option<super::Counted>,
    expected: bool,
) {
    let Some(conn) = shared.next_id() else {
        shared.release(parts.uuid);
        return;
    };
    // Counted as reaching play once the game has the player, below.
    let before_play = counted.as_ref().map(|counted| counted.3.clone());
    let pending = Arc::new(AtomicUsize::new(0));
    let outbox = match io_pool::Outbox::new(pending.clone(), !c.is_memory()) {
        Ok(outbox) => outbox,
        Err(e) => {
            log::warn!("[lan] {e}");
            shared.release(parts.uuid);
            return;
        }
    };
    let latency = Arc::new(AtomicI32::new(0));
    let watch = Arc::new(KeepAliveWatch {
        start: Instant::now(),
        alive: Arc::new(AtomicI64::new(-1)),
    });
    let undrained = Arc::<Undrained>::default();
    let packet_counts = Arc::<super::packet_counts::PacketCounts>::default();
    let sender = PlayerSender {
        undrained: undrained.clone(),
        pending,
        held: Arc::default(),
        staging: Arc::default(),
        late: Arc::default(),
        taken: Arc::default(),
        framing: c.writer.framing(),
        to: To::Pool(outbox.clone(), watch.clone()),
        wire: Some(c.reader.counters.clone()),
        payload_transport: parts.payload_transport.clone(),
        hidden_cauldron_kind: parts.hidden_cauldron_kind,
        datapack_offer: parts.datapack_offer.map(Into::into),
        data_map_generation: Arc::new(parts.data_map_generation.into()),
        announced: parts.channels.announced.clone().unwrap_or_default(),
        viewed_levels: parts.channels.viewed_levels.answer(),
        menu_extra_rev: parts.channels.menu_extra_rev.revision(),
        // Not for a client whose packets a mod rewrites or an older release reads.
        chunk_holds: (rewriter.is_none()
            && c.older_client().is_none()
            && parts.behind_proxy.is_none())
        .then(|| parts.channels.chunk_ref.holds())
        .flatten(),
        packet_counts: packet_counts.clone(),
        connect: typed,
        older_client: c.older_client(),
        info: Arc::new(ConnectionInfo {
            client_build: parts.client_build,
            behind_proxy: parts.behind_proxy,
            ..Default::default()
        }),
    };
    let required_pack = shared
        .config
        .resource_pack
        .as_ref()
        .is_some_and(|p| p.required);
    // A Horizon client that heard the far terrain offer asks for it from here, on
    // this thread (`lod_net`).
    let far = (parts.brand == "horizon")
        .then_some(shared.far.as_ref())
        .flatten()
        .map(|front| {
            let seat = front.seat(conn, Arc::new(sender.clone()));
            sender.set_far_seat(&seat);
            seat
        });
    let session = PlayConn {
        payload_sender: sender.clone(),
        payload_transport: parts.payload_transport,
        conn,
        shared: shared.clone(),
        uuid: parts.uuid,
        name: parts.name.clone(),
        required_pack,
        rate: PacketRate::new(shared.config.rate_limit, Instant::now()),
        latency: latency.clone(),
        sent_at: None,
        next_keep_alive: watch.start + KEEP_ALIVE_EVERY,
        watch,
        counted,
        undrained,
        packet_counts,
        deferred: None,
        fences: Vec::new(),
        far,
    };
    // The ServerPlayer is made with the configuration's client information (updateOptions).
    shared.set_listed(parts.uuid, parts.info.allows_listing);
    let joined = Joined {
        conn,
        uuid: parts.uuid,
        name: parts.name,
        properties: parts.properties,
        info: parts.info,
        brand: parts.brand,
        sender,
        latency,
        address,
        expected,
    };
    let mut session = Box::new(session);
    if shared
        .events
        .send(NetEvent::Joined(Box::new(joined)))
        .is_err()
    {
        session.left("server closed".to_owned());
        session.closed();
        return;
    }
    // From here a duplicate login may kick this session (see `Shared::playing`): marking it
    // only after the `Joined` above queued puts any such kick behind it in the hub's events.
    shared.mark_playing(parts.uuid);
    let report = before_play
        .as_ref()
        .and_then(|before_play| shared.reached_play(before_play));
    // ServerConnectionListener.startMemoryChannel: configureInMemoryPipeline adds no
    // ReadTimeoutHandler (only the TCP listener's channels have one), so a memory connection
    // (the integrated server's own player) never times out on a quiet or busy client.
    // Its outbox is already uncapped for the same reason (`reserve_body`, `Outbox::new`'s
    // `capped`): retention is the output queued while the client is stalled, and dropping
    // it would corrupt the ordered stream while closing it would undo this exemption.
    let timeout = if c.is_memory() {
        Duration::MAX
    } else {
        READ_TIMEOUT
    };
    let (socket, reader, mut writer) = c.detach();
    if let Some(rewriter) = rewriter {
        writer.set_rewriter(
            rewriter,
            Some(Arc::new(shared.payload_local.codecs.clone())),
        );
    }
    io_pool::adopt(socket, (reader, writer), outbox, session, timeout);
    // The minute's report, if reaching play made it due, waits until the socket is posted.
    if let Some(report) = report {
        shared.write_report(report);
    }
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
/// The id an inbound play packet is counted under: its own when the protocol has it, else -1.
fn counted_id(id: i32) -> i32 {
    let known = usize::try_from(id)
        .is_ok_and(|id| id < horizon_protocol::ids::play::serverbound::NAMES.len());
    if known { id } else { -1 }
}

impl PlayConn {
    /// `IntegratedServer.isSingleplayerOwner`: the integrated server's own player,
    /// by name (ignoring case).
    fn is_owner(&self) -> bool {
        self.shared
            .config
            .singleplayer_profile
            .as_ref()
            .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(&self.name))
    }
    /// A decoded event the game's queue refused: held to retry while that is only pressure, but a
    /// packet larger than the whole queue could never be taken, and holding it would keep its
    /// memory until the connection timed out. Such a packet is malformed: it disconnects.
    fn refused(&mut self, err: crate::net::ingress::Refused<NetEvent>) -> io_pool::Verdict {
        use io_pool::Verdict;
        match err.reason {
            crate::net::ingress::Refusal::Pressure if self.shared.events.fits(&err.value) => {
                self.deferred = Some(err.value);
                Verdict::Defer
            }
            crate::net::ingress::Refusal::Pressure => {
                if let NetEvent::Packet(_, packet, bytes) = &err.value {
                    self.undrained.taken(*bytes);
                    return Verdict::Close(format!(
                        "Invalid packet {}: larger than the incoming queue",
                        packet.id()
                    ));
                }
                Verdict::Close("incoming event larger than the incoming queue".to_owned())
            }
            crate::net::ingress::Refusal::Closed => Verdict::Close("server closed".to_owned()),
        }
    }
}
impl io_pool::Session for PlayConn {
    #[cfg(feature = "wire-fixture")]
    fn fixture_ordinal(&self) -> Option<u64> {
        // Acceptance order, not the order concurrent login workers finished.
        self.counted.as_ref().map(|counted| counted.2 + 1)
    }
    /// Forward the player's packet, or say why it ends the connection: a
    /// required resource pack declined, a rate-limit excess, a cookie response
    /// nobody asked for, a malformed packet.
    fn packet(&mut self, id: i32, payload: Vec<u8>) -> io_pool::Verdict {
        use io_pool::Verdict;
        // The disconnect the I/O thread sends for a kick does not pass the player's sender: counted here.
        let counts = self.packet_counts.clone();
        let kick = move |(reason, text): (horizon_core::nbt::Tag, String)| {
            let body = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
            counts.add_body(&body);
            Verdict::Kick(text, body)
        };
        if self.payload_transport.closed() {
            return Verdict::Go;
        }
        if id == crate::net::EXPORT_FENCE
            && matches!(
                self.payload_sender.framing,
                horizon_protocol::connection::Framing::Memory
            )
            && self.is_owner()
            && payload.len() == size_of::<u64>()
        {
            // All earlier packets on this connection have entered the server
            // ingress queue before the client can receive this echo.
            let mut body = horizon_protocol::buf::Writer::new();
            body.varint(id);
            body.bytes(&payload);
            self.fence(body.data);
            return Verdict::Go;
        }
        // Only the ids the protocol has: a client sending others (up to 2^31 of them) must not grow the
        // connection's table, so all of those are counted under one id, -1.
        self.packet_counts.add(
            false,
            counted_id(id),
            horizon_protocol::buf::varint_size(id) + payload.len(),
        );
        let now = Instant::now();
        if let Some(average) = self.rate.as_mut().and_then(|r| r.received(now)) {
            return kick(rate_exceeded(&self.shared, average));
        }
        match play::Serverbound::decode_with_payload_codecs(
            id,
            &payload,
            &self.payload_transport.local.codecs,
        )
        .and_then(checked_play)
        {
            // ServerCommonPacketListenerImpl.handleKeepAlive: only the pending one counts.
            Ok(play::Serverbound::KeepAlive(k)) => {
                if let Some((sent, at)) = self.sent_at
                    && k.id == sent
                {
                    self.watch.alive.store(k.id, Ordering::Relaxed);
                    let ms = i32::try_from(at.elapsed().as_millis()).unwrap_or(i32::MAX);
                    let old = self.latency.load(Ordering::Relaxed);
                    self.latency.store((old * 3 + ms) / 4, Ordering::Relaxed);
                    self.sent_at = None;
                    Verdict::Go
                } else if self.is_owner() {
                    Verdict::Go
                } else {
                    kick((
                        translatable("disconnect.timeout", &[]),
                        "Timed out".to_owned(),
                    ))
                }
            }
            // handleUseItemOn and handleUseItem: `ackBlockChangesUpTo` throws on a negative sequence
            // before anything is done, and the server only logs it ("Failed to handle packet ...,
            // suppressing error"): such a packet does nothing, and no player is disconnected for it.
            Ok(
                play::Serverbound::UseItem(play::UseItem { sequence, .. })
                | play::Serverbound::UseItemOn(play::UseItemOn { sequence, .. }),
            ) if sequence < 0 => Verdict::Go,
            Ok(play::Serverbound::ResourcePack(r))
                if r.action == PACK_DECLINED && self.required_pack =>
            {
                kick(pack_rejected(&self.shared, &self.name, r.id))
            }
            // ServerCommonPacketListenerImpl.handleCookieResponse: the server asks for no cookie, so
            // a response is always unexpected, for the singleplayer owner too.
            Ok(play::Serverbound::CookieResponse(_)) => kick((
                translatable("multiplayer.disconnect.unexpected_query_response", &[]),
                "Unexpected custom data from client".to_owned(),
            )),
            Ok(p) => {
                let p = match p {
                    play::Serverbound::CustomPayload(payload) => {
                        match crate::raw_payloads::Incoming::classify(
                            &self.payload_transport,
                            Phase::Play,
                            payload,
                        ) {
                            Ok(crate::raw_payloads::Classified::Application(incoming)) => {
                                let endpoint = crate::raw_payloads::Endpoint::server(
                                    self.payload_sender.clone(),
                                );
                                crate::raw_payloads::dispatch(
                                    incoming,
                                    endpoint.clone(),
                                    crate::raw_payloads::MainQueue::Server {
                                        events: self.shared.events.clone(),
                                        endpoint,
                                        conn: Some(self.conn),
                                    },
                                );
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Raw(deliveries)) => {
                                for incoming in deliveries {
                                    let endpoint = crate::raw_payloads::Endpoint::server(
                                        self.payload_sender.clone(),
                                    );
                                    crate::raw_payloads::dispatch(
                                        incoming,
                                        endpoint.clone(),
                                        crate::raw_payloads::MainQueue::Server {
                                            events: self.shared.events.clone(),
                                            endpoint,
                                            conn: Some(self.conn),
                                        },
                                    );
                                }
                                return Verdict::Go;
                            }
                            // Far terrain: checked and queued here, never reaching the tick.
                            Ok(crate::raw_payloads::Classified::Other(payload))
                                if payload.channel == crate::lod_net::CHANNEL =>
                            {
                                let kicked = self.far.as_ref().is_some_and(|seat| {
                                    seat.request(&payload.data, now)
                                        == crate::lod_net::Handled::Kick
                                });
                                return if kicked {
                                    let (reason, text) =
                                        far_terrain_exceeded(&self.shared, &self.name);
                                    // The disconnect below is connection-local and
                                    // teardown publishes only `Left`; send the
                                    // kick first so the game still publishes it
                                    // once, with its reason, as `player_kicked`
                                    // (the `Left` follows, in channel order).
                                    let _ = self.shared.events.send_over_budget(NetEvent::Kicked {
                                        conn: self.conn,
                                        player: self.uuid,
                                        name: self.name.clone(),
                                        reason: text.clone(),
                                    });
                                    kick((reason, text))
                                } else {
                                    Verdict::Go
                                };
                            }
                            Ok(crate::raw_payloads::Classified::Other(payload))
                                if self
                                    .payload_sender
                                    .announced
                                    .apply(&payload.channel, &payload.data) =>
                            {
                                return Verdict::Go;
                            }
                            Ok(crate::raw_payloads::Classified::Other(payload)) => {
                                play::Serverbound::CustomPayload(payload)
                            }
                            Err(error) => return Verdict::Close(error.to_string()),
                        }
                    }
                    packet => packet,
                };
                // Bounded here, where packets are made, not only where the hub drains them.
                if !self.undrained.handed(payload.len()) {
                    return kick(undrained_exceeded(&self.shared, &self.name));
                }
                self.forward(NetEvent::Packet(self.conn, Box::new(p), payload.len()))
            }
            // A malformed packet disconnects like vanilla's decoder exception.
            Err(e) => Verdict::Close(format!("Invalid packet {id}: {e}")),
        }
    }
    fn flush_deferred(&mut self) -> io_pool::Verdict {
        use io_pool::Verdict;
        let Some(event) = self.deferred.take() else {
            return Verdict::Go;
        };
        self.forward(event)
    }
    /// ServerCommonPacketListenerImpl.keepConnectionAlive: a keep-alive 15 s
    /// after the last was answered. The game thread times a client out
    /// ([`PlayerSender::timed_out`]).
    fn tick(&mut self, now: Instant) -> Option<Vec<u8>> {
        // The keep-alive goes out through the I/O thread, not the player's sender: counted here.
        let body = self.payload_tick(now)?;
        self.packet_counts.add_body(&body);
        Some(body)
    }
    fn left(&mut self, reason: String) {
        if let Some(seat) = &self.far {
            seat.close();
        }
        if let Some(NetEvent::Packet(_, _, bytes)) = self.deferred.take() {
            self.undrained.taken(bytes);
        }
        if self
            .shared
            .events
            .send_over_budget(NetEvent::Left(self.conn, reason))
            .is_err()
        {
            log::warn!(
                "Horizon: conn {}'s leave was dropped; the hub keeps its guest until a duplicate login replaces it",
                self.conn
            );
        }
        self.shared.closing.fetch_add(1, Ordering::AcqRel);
    }
    fn closed(&mut self) {
        self.payload_transport.close();
        self.shared.closing.fetch_sub(1, Ordering::AcqRel);
        self.shared.release(self.uuid);
        self.counted = None;
    }
}

/// RateKickingConnection: the packets a second a connection averages, as
/// Connection.tickSecond keeps it, against server.properties' rate-limit.
struct PacketRate {
    limit: f32,
    received: u32,
    average: f32,
    next: Instant,
}
impl PacketRate {
    /// The tracker of a connection, or none when the limit is off (0 or less).
    fn new(limit: i32, now: Instant) -> Option<Self> {
        (limit > 0).then(|| Self {
            limit: limit as f32,
            received: 0,
            average: 0.0,
            next: now + Duration::from_secs(1),
        })
    }
    /// A packet arrived. Every whole second the average updates
    /// (Mth.lerp(0.75F, received, average)): over the limit, Some of it.
    fn received(&mut self, now: Instant) -> Option<f32> {
        let exceeded = if now >= self.next {
            // One tick with the count, then a packetless tick's 0.75 decay
            // for each further whole second already gone.
            let first = self.received as f32 + 0.75 * (self.average - self.received as f32);
            self.average = first;
            self.received = 0;
            let elapsed = (now - self.next).as_secs() + 1;
            if elapsed > 1 {
                self.average *= 0.75f32.powi((elapsed - 1) as i32);
            }
            self.next += Duration::from_secs(elapsed);
            (first > self.limit).then_some(first)
        } else {
            None
        };
        self.received = self.received.saturating_add(1);
        exceeded
    }
}

const COMMAND_SUGGESTION: i32 = horizon_protocol::ids::play::serverbound::COMMAND_SUGGESTION;

/// A play packet as vanilla's decoders read it.
fn checked_play(packet: play::Serverbound) -> horizon_protocol::Result<play::Serverbound> {
    match &packet {
        // ServerboundCommandSuggestionPacket: a VarInt id, then the command, at most
        // 32500 chars. The game reads it later; its codec's limits apply here.
        play::Serverbound::Unknown(COMMAND_SUGGESTION, body) => {
            let mut r = horizon_protocol::buf::Reader::new(body);
            r.varint()?;
            r.string(32500)?;
            Ok(packet)
        }
        _ => Ok(packet),
    }
}

/// Packet bodies at least this large are compressed once for every
/// connection: chunk columns, mostly, which every player near them receives.
const SHARED_FRAME_MIN: usize = 8 << 10;
/// The compressed frames kept, in bytes; the oldest go first.
const SHARED_FRAME_BYTES: usize = 32 << 20;

/// Compressed frame contents by the body they were made from: its length,
/// one 128-bit hash of it keyed by a random secret, and the threshold.
struct SharedFrames {
    /// XXH3's secret, random for each run, so that no body can be made to
    /// share its hash with another.
    secret: Box<[u8]>,
    frames: Mutex<FrameCache>,
    /// [`SHARED_FRAME_BYTES`].
    limit: usize,
    /// Whether the frames are kept by `chunk_cache`'s policy (age, and a budget shared with the
    /// chunk encoders') rather than by `limit` alone.
    adaptive: bool,
    /// Keep no frame past the moment it is made (`noframes`, a diagnostic).
    keep_none: bool,
}
type FrameKey = (usize, u128, usize);
/// A frame's contents, made once: whoever asks while another thread
/// compresses the same body waits for it rather than compressing it again.
type Frame = Arc<std::sync::OnceLock<Result<Arc<[u8]>, String>>>;
/// A frame, with what `chunk_cache` counts of it.
struct FrameEntry {
    frame: Frame,
    /// `now_ms` when it was asked for first, and when it was finished.
    asked: u32,
    made: u32,
    hits: u32,
    /// What compressing it took (µs), and its bytes once made (counted in `bytes`).
    cost_us: u32,
    bytes: usize,
}
#[derive(Default)]
struct FrameCache {
    frames: crate::fast_hash::FxHashMap<FrameKey, FrameEntry>,
    order: std::collections::VecDeque<FrameKey>,
    /// The bytes of the frames made and still here.
    bytes: usize,
}
impl FrameCache {
    /// Drop the oldest frame for `why`.
    fn pop(&mut self, why: chunk_cache::Why) -> bool {
        let Some(old) = self.order.pop_front() else {
            return false;
        };
        if let Some(entry) = self.frames.remove(&old) {
            self.bytes -= entry.bytes;
            if entry.bytes > 0 {
                chunk_cache::stats()
                    .frames
                    .dropped(why, entry.bytes, entry.hits);
            }
        }
        true
    }
}
impl SharedFrames {
    fn get() -> &'static Self {
        static FRAMES: std::sync::OnceLock<SharedFrames> = std::sync::OnceLock::new();
        FRAMES.get_or_init(|| {
            let policy = chunk_cache::Policy::get();
            let mut frames = Self::new(SHARED_FRAME_BYTES);
            frames.adaptive = !policy.legacy;
            frames.keep_none = !policy.frames;
            frames
        })
    }
    fn new(limit: usize) -> Self {
        use std::hash::{BuildHasher, Hasher};
        // 192 bytes, as XXH3's default secret.
        let secret = (0..24)
            .flat_map(|i: usize| {
                let mut h = std::hash::RandomState::new().build_hasher();
                h.write_usize(i);
                h.finish().to_le_bytes()
            })
            .collect();
        Self {
            secret,
            frames: Mutex::default(),
            limit,
            adaptive: false,
            keep_none: false,
        }
    }
    fn cache(&self) -> std::sync::MutexGuard<'_, FrameCache> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The frames kept and the bytes of their contents.
    fn census(&self) -> (usize, usize) {
        let cache = self.cache();
        (cache.frames.len(), cache.bytes)
    }
    /// Drop the frames nobody has asked for in as long as the policy lets them stay (longer
    /// while players' views overlap, a moment when they do not), and the oldest while the
    /// caches hold more than their shared budget.
    fn evict(&self, cache: &mut FrameCache) {
        if !self.adaptive {
            while cache.bytes > self.limit && cache.pop(chunk_cache::Why::Budget) {}
            // `noframes`, a diagnostic: none kept for later, whatever else the policy is.
            if self.keep_none {
                while cache.pop(chunk_cache::Why::Old) {}
            }
            return;
        }
        let policy = chunk_cache::Policy::get();
        let ttl = match (policy.frames, chunk_cache::retaining()) {
            (false, _) => 0,
            (true, true) => policy.frame_ttl_ms,
            (true, false) => policy.frame_idle_ttl_ms,
        };
        let now = chunk_cache::now_ms();
        while let Some(front) = cache.order.front() {
            let old = cache
                .frames
                .get(front)
                .is_some_and(|e| e.bytes > 0 && now.wrapping_sub(e.made.max(e.asked)) > ttl);
            if !old || !cache.pop(chunk_cache::Why::Old) {
                break;
            }
        }
        while cache.bytes > 0
            && chunk_cache::retained_bytes() > chunk_cache::budget()
            && cache.pop(chunk_cache::Why::Budget)
        {}
    }
    /// `frame::contents(body, Some(threshold))`, compressed only when no
    /// connection has sent the same body lately or compresses it now.
    fn contents(
        &self,
        body: &[u8],
        threshold: usize,
        shared: bool,
    ) -> horizon_protocol::Result<Arc<[u8]>> {
        let stats = chunk_cache::stats();
        if self.adaptive && !shared {
            // Sent to one connection: nobody else will ask for it.
            let start = Instant::now();
            let contents = horizon_protocol::frame::contents(body, Some(threshold))?;
            stats.compressions.fetch_add(1, Ordering::Relaxed);
            stats
                .compress_in
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            stats
                .compress_out
                .fetch_add(contents.len() as u64, Ordering::Relaxed);
            stats
                .compress_ns
                .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
            return Ok(contents.into());
        }
        let hash = xxhash_rust::xxh3::xxh3_128_with_secret(body, &self.secret);
        let key = (body.len(), hash, threshold);
        let (frame, made_here) = {
            let mut cache = self.cache();
            stats.frames.lookups.fetch_add(1, Ordering::Relaxed);
            let now = chunk_cache::now_ms();
            match cache.frames.get_mut(&key) {
                Some(entry) => {
                    let frame = entry.frame.clone();
                    match frame.get() {
                        Some(Ok(contents)) => {
                            stats.frames.hit(
                                contents.len(),
                                now.wrapping_sub(entry.made),
                                u64::from(entry.cost_us) * 1000,
                            );
                            entry.hits += 1;
                            // A read keeps it for another while.
                            entry.asked = now;
                        }
                        _ => {
                            // Another thread is compressing it right now.
                            stats.frame_waits.fetch_add(1, Ordering::Relaxed);
                            stats
                                .frames
                                .hit(0, 0, u64::from(entry.cost_us.max(1)) * 1000);
                            entry.hits += 1;
                        }
                    }
                    (frame, false)
                }
                None => {
                    let frame = Frame::default();
                    cache.frames.insert(
                        key,
                        FrameEntry {
                            frame: frame.clone(),
                            asked: now,
                            made: now,
                            hits: 0,
                            cost_us: 0,
                            bytes: 0,
                        },
                    );
                    cache.order.push_back(key);
                    (frame, true)
                }
            }
        };
        let start = Instant::now();
        let contents = frame
            .get_or_init(|| {
                horizon_protocol::frame::contents(body, Some(threshold))
                    .map(Arc::from)
                    .map_err(|e| e.to_string())
            })
            .clone()
            .map_err(horizon_protocol::Error::new)?;
        if made_here {
            let took = start.elapsed();
            stats.compressions.fetch_add(1, Ordering::Relaxed);
            stats
                .compress_in
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            stats
                .compress_out
                .fetch_add(contents.len() as u64, Ordering::Relaxed);
            stats
                .compress_ns
                .fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
            let mut cache = self.cache();
            // Unless pushed out while it was being made.
            if let Some(entry) = cache.frames.get_mut(&key)
                && Arc::ptr_eq(&entry.frame, &frame)
            {
                entry.bytes = contents.len();
                entry.made = chunk_cache::now_ms();
                entry.asked = entry.made;
                entry.cost_us = took.as_micros().min(u128::from(u32::MAX)) as u32;
                stats.frames.stored(contents.len(), took.as_nanos() as u64);
                cache.bytes += contents.len();
            }
            self.evict(&mut cache);
        }
        Ok(contents)
    }
}

/// The compression threshold of the last remote (compressed) connection, or -1 when none
/// has logged in: what [`precompress`] compresses for.
static REMOTE_THRESHOLD: AtomicI32 = AtomicI32::new(-1);

/// Compress `body` into the shared frames now, on the calling (worker) thread, when a remote
/// connection has logged in, so the connections' writer threads find it done instead of each
/// compressing its chunk columns one after another.
pub(super) fn precompress(body: &[u8]) {
    let Ok(t) = usize::try_from(REMOTE_THRESHOLD.load(Ordering::Relaxed)) else {
        return;
    };
    if body.len() >= t.max(SHARED_FRAME_MIN) {
        let _ = SharedFrames::get().contents(body, t, true);
    }
}

/// The compressed frames shared by every connection: how many and their bytes.
pub fn shared_frame_census() -> (usize, usize) {
    SharedFrames::get().census()
}

/// Drop the compressed frames kept for other connections, with their table's
/// memory: nobody is on to send them to. A frame being made is still handed to
/// whoever waits for it.
pub fn forget_shared_frames() {
    let mut cache = SharedFrames::get().cache();
    while cache.pop(chunk_cache::Why::Other) {}
    *cache = FrameCache::default();
}

/// Drop the compressed frames nobody has asked for lately (`SharedFrames::evict`), which only
/// a new frame does on its own.
pub fn sweep_shared_frames() {
    let frames = SharedFrames::get();
    let mut cache = frames.cache();
    frames.evict(&mut cache);
}

/// Frame one packet body into `out`: a large one compressed through
/// [`SharedFrames`], so a chunk column sent to fifty players is compressed
/// once, not fifty times. The bytes on the wire are the same.
///
/// `shared`: the body goes to several connections (a `Body::Shared`), so its frame is worth
/// keeping for them; one for a single connection is compressed on its own, nothing hashed or kept.
pub(super) fn frame_body(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    shared: bool,
) -> horizon_protocol::Result<()> {
    // Renumbered first for a client of an older release; one with no such packet gets nothing, and what a packet
    // brought with it (a boat's wood, an experience orb's value) follows it.
    // A client of this release no mod rewrites for takes the body as it is: no allocation per packet.
    if writer.for_client_is_plain() {
        return frame_one(writer, body, out, shared);
    }
    for body in writer.for_client(body)? {
        frame_one(writer, &body, out, shared)?;
    }
    Ok(())
}

/// One packet body, already in the client's numbering, framed into `out`.
fn frame_one(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    shared: bool,
) -> horizon_protocol::Result<()> {
    match writer.framing() {
        horizon_protocol::connection::Framing::Network(Some(t))
            if body.len() >= t.max(SHARED_FRAME_MIN) =>
        {
            writer.frame_into(&SharedFrames::get().contents(body, t, shared)?, out);
        }
        // At `MAX_FRAME` or over, `contents` refuses it before anything is written (a threshold
        // above 2 MiB).
        horizon_protocol::connection::Framing::Network(Some(t))
            if body.len() < t && body.len() < horizon_protocol::frame::MAX_FRAME =>
        {
            writer.frame_small_into(body, out);
        }
        _ => writer.frame_into(&writer.contents(body)?, out),
    }
    Ok(())
}

/// [`frame_body`] for a run of bodies: a small one is framed without touching the connection's
/// counters, its count and bytes added to `tally`, for the caller to give to
/// `ConnWriter::count_frames` once (two atomic adds for each packet, 32 000 packets a tick).
pub(super) fn frame_body_tallied(
    writer: &mut ConnWriter,
    body: &[u8],
    out: &mut Vec<u8>,
    tally: &mut (i64, i64),
    shared: bool,
) -> horizon_protocol::Result<()> {
    if let horizon_protocol::connection::Framing::Network(Some(t)) = writer.framing()
        && body.len() < t
        && body.len() < horizon_protocol::frame::MAX_FRAME
        && writer.for_client_is_plain()
    {
        tally.1 += writer.frame_small_uncounted(body, out);
        tally.0 += 1;
        return Ok(());
    }
    frame_body(writer, body, out, shared)
}

/// The keep-alive clock of a play connection, shared by its network thread
/// (which sends the keep-alives) and the game thread (which watches them).
struct KeepAliveWatch {
    /// What keep-alive ids count from: an id is its sending time in ms.
    start: Instant,
    /// The id of the last keep-alive the client answered (-1: none yet).
    alive: Arc<AtomicI64>,
}
impl KeepAliveWatch {
    /// keepConnectionAlive sends a keep-alive 15 s after the last and drops
    /// a client that has not answered it 15 s later: nothing answered of
    /// what was sent in the last 30 s.
    fn timed_out(&self) -> bool {
        let answered = u64::try_from(self.alive.load(Ordering::Relaxed)).unwrap_or(0);
        self.start.elapsed() > Duration::from_millis(answered) + 2 * KEEP_ALIVE_EVERY
    }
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
mod tests {
    use super::io_pool::Verdict;

    include!("profession_join_tests.rs");

    /// A body too long for a frame is refused, not framed small, even under a compression
    /// threshold above `MAX_FRAME`: nothing is written and the cipher does not move on.
    #[test]
    fn a_body_too_long_for_a_frame_is_refused_under_a_high_threshold() {
        use horizon_protocol::frame::MAX_FRAME;
        let writer = || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let mut c = Connection::from_stream(stream).unwrap();
            c.set_compression(i32::MAX);
            c.enable_encryption(&[5; 16]);
            let (_, writer) = c.split();
            (listener, writer)
        };
        let ((_a, mut refused), (_b, mut fresh)) = (writer(), writer());
        let long = vec![1u8; MAX_FRAME];
        let mut out = Vec::new();
        assert!(frame_body(&mut refused, &long, &mut out, true).is_err());
        let mut tally = (0, 0);
        assert!(frame_body_tallied(&mut refused, &long, &mut out, &mut tally, true).is_err());
        assert!(out.is_empty());
        assert_eq!(tally, (0, 0));
        // One byte shorter still fits.
        let mut framed = Vec::new();
        frame_body(&mut writer().1, &long[1..], &mut framed, true).unwrap();
        assert!(!framed.is_empty());
        let (mut after, mut want) = (Vec::new(), Vec::new());
        frame_body(&mut refused, &[1, 2, 3], &mut after, true).unwrap();
        frame_body(&mut fresh, &[1, 2, 3], &mut want, true).unwrap();
        assert_eq!(after, want);
    }

    /// A float, double or short in a component (a translate `with` argument) is a JSON number.
    #[test]
    fn component_json_keeps_numeric_arguments() {
        use horizon_core::nbt::Tag;
        let with = Tag::List(vec![
            Tag::Float(2.5f32.to_bits()),
            Tag::Double(1.0f64.to_bits()),
            Tag::Short(7),
        ]);
        let tag = Tag::compound([("translate", Tag::String("k".into())), ("with", with)]);
        assert_eq!(
            component_json(&tag),
            r#"{"translate":"k","with":[2.5,1,7]}"#
        );
    }

    /// Bodies shared between players reach each of them as the same bytes, in the order
    /// they were sent among the player's own.
    #[test]
    fn shared_bodies_reach_every_player_in_order() {
        let shared: Vec<Body> = [vec![1, 2, 3], vec![4]]
            .into_iter()
            .map(Body::shared)
            .collect();
        let players: Vec<_> = (0..2)
            .map(|_| {
                let (tx, rx) = std::sync::mpsc::channel();
                (PlayerSender::new(tx, Arc::default()), rx)
            })
            .collect();
        {
            let _holding = Holding::start();
            for (i, (sender, _)) in players.iter().enumerate() {
                sender.send(vec![9, i as u8]);
                sender.send_many(shared.iter().cloned());
                sender.send_many([vec![8]]);
            }
            flush_all(players.iter().map(|(sender, _)| sender));
        }
        for (i, (_, rx)) in players.iter().enumerate() {
            let Ok(Out::Packets(bodies)) = rx.try_recv() else {
                panic!("expected the held packets");
            };
            assert_eq!(bodies, [vec![9, i as u8], vec![1, 2, 3], vec![4], vec![8]]);
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn undrained_packets_stop_at_twice_the_inbox() {
        let u = Undrained::default();
        // Up to the cap, counted; one more is refused and counts nothing.
        for _ in 0..Undrained::MAX_PACKETS {
            assert!(u.handed(3));
        }
        assert!(!u.handed(3));
        // The hub taking one gives its place back.
        u.taken(3);
        assert!(u.handed(3));
        // Bytes too: a few large packets reach the byte cap long before the count.
        let big = Undrained::default();
        let size = Undrained::MAX_BYTES / 4;
        for _ in 0..4 {
            assert!(big.handed(size));
        }
        assert!(!big.handed(1));
        big.taken(size);
        assert!(big.handed(size));
    }
    use super::*;

    /// The profile's wire limits: a list past one is refused whole, so the login's own
    /// properties are sent, and the 16th property is still taken.
    #[test]
    fn a_modded_login_profile_keeps_the_profiles_wire_limits() {
        let property = |name: &str, value: &str, signature: Option<&str>| {
            mod_api::ProfileProperty::new(name.into(), value.into(), signature.map(str::to_owned))
        };
        assert_eq!(
            login_profile_properties(vec![property("textures", "e30=", Some("s"))]),
            Some(vec![login::Property {
                name: "textures".into(),
                value: "e30=".into(),
                signature: Some("s".into()),
            }])
        );
        assert_eq!(login_profile_properties(Vec::new()), Some(Vec::new()));
        assert!(
            login_profile_properties(
                (0..16)
                    .map(|i| property(&format!("p{i}"), "v", None))
                    .collect()
            )
            .is_some(),
            "the sixteenth property is allowed"
        );
        assert!(
            login_profile_properties(
                (0..17)
                    .map(|i| property(&format!("p{i}"), "v", None))
                    .collect()
            )
            .is_none(),
            "a seventeenth property is not"
        );
        assert!(login_profile_properties(vec![property("", "v", None)]).is_none());
        assert!(
            login_profile_properties(vec![property(&"\u{1F600}".repeat(33), "v", None)]).is_none(),
            "an astral character counts two UTF-16 units: 33 are over 64"
        );
        assert!(login_profile_properties(vec![property("n", &"v".repeat(32768), None)]).is_none());
        assert!(
            login_profile_properties(vec![property("n", "v", Some(&"s".repeat(1025)))]).is_none()
        );
    }

    /// A mod's login-profile edit is what the login success sends, with the login's own uuid and
    /// name; a list past the profile limits falls back to the login's own properties.
    #[test]
    fn a_modded_login_profile_reaches_the_login_success() {
        use mod_api::{Hooks, ModEntry, ProfileProperty};

        // The library's test adapter installs process-wide, once; it must dispatch this hook.
        crate::native_client_hooks::test_hooks::install();

        #[derive(Default)]
        struct Skin;
        #[mod_api::__subscriptions]
        impl Hooks for Skin {
            fn player_login_profile(&self, event: &mut mod_api::PlayerLoginProfileEvent<'_>) {
                event.properties.retain(|p| p.name != "textures");
                event.properties.push(ProfileProperty::new(
                    "textures".into(),
                    "new".into(),
                    Some("signed".into()),
                ));
            }
        }

        #[derive(Default)]
        struct TooMany;
        #[mod_api::__subscriptions]
        impl Hooks for TooMany {
            fn player_login_profile(&self, event: &mut mod_api::PlayerLoginProfileEvent<'_>) {
                *event.properties = (0..17)
                    .map(|i| ProfileProperty::new(format!("p{i}"), "v".into(), None))
                    .collect();
            }
        }

        let lan = crate::lan::Lan::start_with(
            Arc::new(SyncData::empty()),
            crate::lan::NetConfig {
                listen: false,
                ..crate::lan::NetConfig::loopback(0, "Mods".into(), 8)
            },
        )
        .unwrap();

        let login = |mods: mod_platform::Mods| {
            mod_platform::testing::with_mods(mods, || {
                let (client, server) = horizon_protocol::connection::Pipe::pair();
                let shared = lan.shared.clone();
                let serve = mod_platform::testing::inherit_mods(move |_: &()| {
                    let _ = super::serve_local(server, shared);
                });
                let worker =
                    horizon_guest_stack::spawn("mod-login".into(), move || serve(&())).unwrap();
                let profile = login_profile(&mut Connection::local(client), "Alex");
                worker.join().unwrap();
                profile
            })
        };

        let profile = login(vec![ModEntry::new("skin", Box::new(Skin))].into());
        assert_eq!(profile.uuid, offline_uuid("Alex"));
        assert_eq!(profile.name, "Alex");
        assert_eq!(
            profile.properties,
            vec![login::Property {
                name: "textures".into(),
                value: "new".into(),
                signature: Some("signed".into()),
            }]
        );

        let profile = login(vec![ModEntry::new("too-many", Box::new(TooMany))].into());
        assert_eq!(profile.uuid, offline_uuid("Alex"));
        assert_eq!(profile.name, "Alex");
        assert!(
            profile.properties.is_empty(),
            "a list past the limits keeps the login's own properties"
        );
    }

    /// A mod hears a Login Start's address, name, protocol and host, and its refusal reaches
    /// the client with its reason as the very first packet: an online server has asked for no
    /// encryption, and so for no Mojang lookup.
    #[test]
    fn a_refused_login_start_disconnects_before_encryption() {
        use mod_api::{Flow, Hooks, ModEntry, PlayerLoginStartEvent};

        crate::native_client_hooks::test_hooks::install();

        type Seen = Arc<std::sync::Mutex<Vec<(String, String, i32, String)>>>;
        struct Gate(Seen);
        #[mod_api::__subscriptions]
        impl Hooks for Gate {
            fn player_login_start(&self, event: &mut PlayerLoginStartEvent<'_>) -> Flow {
                self.0.lock().unwrap().push((
                    event.address.to_owned(),
                    event.name.to_owned(),
                    event.protocol,
                    event.host.to_owned(),
                ));
                *event.reason = Some(mod_api::Text::literal("No bots"));
                Flow::Cancel
            }
        }

        let lan = crate::lan::Lan::start_with(
            Arc::new(SyncData::empty()),
            crate::lan::NetConfig {
                listen: false,
                online: Some(Arc::new(crate::lan::OnlineMode::generate(false).unwrap())),
                ..crate::lan::NetConfig::loopback(0, "Mods".into(), 8)
            },
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let seen = Seen::default();
        let mods: mod_platform::Mods =
            vec![ModEntry::new("gate", Box::new(Gate(seen.clone())))].into();
        let reply = mod_platform::testing::with_mods(mods, || {
            let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, peer) = listener.accept().unwrap();
            let shared = lan.shared.clone();
            let serve = mod_platform::testing::inherit_mods(move |server: &std::net::TcpStream| {
                let c = Connection::from_stream(server.try_clone().unwrap()).unwrap();
                let _ = super::serve_connection(c, peer, shared, None);
            });
            let worker =
                horizon_guest_stack::spawn("mod-gate".into(), move || serve(&server)).unwrap();
            let mut c = Connection::from_stream(client).unwrap();
            c.send(
                &handshake::Serverbound::Intention(handshake::Intention {
                    protocol: PROTOCOL_VERSION,
                    host: "play.example\0proxy".into(),
                    port: 25565,
                    intent: handshake::LOGIN,
                })
                .encode(),
            )
            .unwrap();
            c.send(
                &login::Serverbound::Hello(login::ServerHello {
                    name: "Bot_1".into(),
                    uuid: 0,
                })
                .encode(),
            )
            .unwrap();
            let (id, payload) = c.recv().unwrap();
            worker.join().unwrap();
            login::Clientbound::decode(id, &payload).unwrap()
        });
        match reply {
            login::Clientbound::Disconnect(d) => assert_eq!(d.reason_json, "\"No bots\""),
            other => panic!("expected a disconnect, got {other:?}"),
        }
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                "127.0.0.1".to_owned(),
                "Bot_1".to_owned(),
                PROTOCOL_VERSION,
                "play.example".to_owned()
            )]
        );
    }

    /// arismoko/horizon#3209: a client may announce its channels while the server waits on a configuration
    /// task (here the code of conduct). With no typed declaration the wait reads packets
    /// itself; the list must still be kept.
    #[test]
    fn channels_announced_during_a_configuration_wait_are_kept() {
        use horizon_protocol::connection::Pipe;
        use horizon_protocol::packets::custom_payload::CustomPayload;
        let (client, server) = Pipe::pair();
        let mut client = Connection::local(client);
        let mut server = Connection::local(server);
        for packet in [
            cfg::Serverbound::CustomPayload(CustomPayload {
                channel: "minecraft:register".into(),
                data: b"voicechat:secret\0bungeecord:main".to_vec(),
            }),
            cfg::Serverbound::CustomPayload(CustomPayload {
                channel: "minecraft:unregister".into(),
                data: b"bungeecord:main".to_vec(),
            }),
            cfg::Serverbound::AcceptCodeOfConduct(horizon_protocol::packets::Empty),
        ] {
            client.send(&packet.encode()).unwrap();
        }
        let transport = Transport::empty();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
        assert!(io.sender.is_none(), "the wait reads packets itself");
        let mut negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
            transport.local.manifest.clone(),
        );
        let mut info = ClientInformation::new(10);
        accept_code_of_conduct(
            &mut io,
            "Be kind.",
            &mut info,
            &transport,
            &mut negotiation,
            PROMPT_LIMIT,
        )
        .unwrap();
        let announced = io.channels.announced.as_ref().map(|list| list.list());
        assert_eq!(announced, Some(vec!["voicechat:secret".to_owned()]));
    }

    /// handleSelectKnownPacks once the packs were answered finishes a task that is not current,
    /// which drops the connection: a configuration wait does not decode such lists forever.
    #[test]
    fn known_packs_sent_again_during_a_configuration_wait_disconnect() {
        use horizon_protocol::connection::Pipe;
        let (client, server) = Pipe::pair();
        let mut client = Connection::local(client);
        let mut server = Connection::local(server);
        let again = cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs: vec![] });
        client.send(&again.encode()).unwrap();
        let transport = Transport::empty();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
        let mut negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
            transport.local.manifest.clone(),
        );
        let mut info = ClientInformation::new(10);
        let result = accept_code_of_conduct(
            &mut io,
            "Be kind.",
            &mut info,
            &transport,
            &mut negotiation,
            PROMPT_LIMIT,
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.contains(UNEXPECTED_TASK)),
            "{result:?}"
        );
    }

    /// A client that keeps the connection alive but never answers a prompt (here the code of
    /// conduct) is closed at the prompt's limit, however often it sends.
    #[test]
    fn a_prompt_never_answered_ends_at_its_limit() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut client = Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
            let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
            while client.send(&pong).is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut server = Connection::from_stream(stream).unwrap();
        server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
        let transport = Transport::empty();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
        let mut negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
            transport.local.manifest.clone(),
        );
        let mut info = ClientInformation::new(10);
        let (done, result) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                let answer = accept_code_of_conduct(
                    &mut io,
                    "Be kind.",
                    &mut info,
                    &transport,
                    &mut negotiation,
                    Duration::from_millis(300),
                );
                let _ = done.send((answer, start.elapsed()));
            });
            let (answer, took) = result
                .recv_timeout(Duration::from_secs(5))
                .expect("the prompt was still waiting after 5 s");
            assert_eq!(
                answer.unwrap_err(),
                horizon_protocol::Error::timed_out().to_string()
            );
            assert!(took < Duration::from_secs(2), "{took:?}");
        });
    }

    /// The queue can pick up a frame just as the server pauses for its own work.
    /// Force that ordering without having to win a race with a second thread.
    #[cfg(windows)]
    #[test]
    fn a_queued_write_stays_bounded_during_a_configuration_pause() {
        for (encrypted, normal) in [(false, 30), (true, 30), (false, 3)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut peer = Connection::from_stream(
                std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap(),
            )
            .unwrap();
            let mut server = Connection::from_stream(listener.accept().unwrap().0).unwrap();
            peer.reader
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            if encrypted {
                peer.enable_encryption(&[7; 16]);
                server.enable_encryption(&[7; 16]);
            }
            let normal = Duration::from_secs(normal);
            server.writer.set_write_timeout(Some(normal)).unwrap();
            let mut watch = ConfigurationWatch::start(&server, Duration::from_secs(10)).unwrap();
            watch.limit_writes(&mut server).unwrap();
            let mut writer = server.writer.take();
            for (value, prompt, maximum) in [(1, None, 10), (2, Some(Duration::from_secs(2)), 2)] {
                watch.pause(prompt);
                writer.send(&[0, value]).unwrap();
                assert_eq!(peer.recv().unwrap(), (0, vec![value]));
                let applied = writer.write_timeout().unwrap().unwrap();
                assert!(applied <= normal.min(Duration::from_secs(maximum)));
                watch.resume();
            }
            server.writer = writer;
            assert!(!watch.finish());
            server.writer.clear_write_limit().unwrap();
            assert_eq!(server.writer.write_timeout().unwrap(), Some(normal));
            server.send(&[0, 3]).unwrap();
            assert_eq!(peer.recv().unwrap(), (0, vec![3]));
        }
    }

    /// A configuration deadline that passed while the configuring thread worked, before the watch
    /// thread woke to it, fires at the next phase change or at the stop: the connection closes
    /// and the login counts as timed out. The watch here has no thread, so only those checks can
    /// fire it.
    #[test]
    fn a_passed_configuration_deadline_fires_before_a_phase_change() {
        use std::io::Read;
        let passed = |listener: &std::net::TcpListener| {
            let peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let (stream, _) = listener.accept().unwrap();
            let server = Connection::from_stream(stream).unwrap();
            let state = WatchState {
                deadline: Some(Instant::now()),
                ..WatchState::default()
            };
            let watch = ConfigurationWatch {
                shared: Some(std::sync::Arc::new((
                    std::sync::Mutex::new(state),
                    std::sync::Condvar::new(),
                ))),
                thread: None,
                left: Duration::from_secs(60),
                since: None,
                closer: Some(server.reader.closer().unwrap()),
            };
            (peer, server, watch)
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // A prompt's pause, then the stop.
        let (mut peer, _server, mut watch) = passed(&listener);
        watch.pause(Some(Duration::from_secs(60)));
        let fired = watch.finish();
        let read = peer.read(&mut [0; 16]).map_err(|e| e.kind());
        assert!(fired, "the pause replaced a deadline that had passed");
        assert_eq!(read, Ok(0), "the connection stayed open");
        // The stop alone.
        let (_peer, _server, watch) = passed(&listener);
        assert!(watch.finish(), "the stop missed a deadline that had passed");
    }

    /// The resource pack prompt: the player's answer within the prompt's limit; once the client
    /// reports progress, the download and load within a limit of their own, counted from that
    /// first report, which a later report doesn't renew. A client that never answers ends at the
    /// prompt's limit.
    #[test]
    fn a_resource_pack_gets_its_answer_then_its_download_limit() {
        for progress in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                let mut client =
                    Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
                let report = |action| {
                    cfg::Serverbound::ResourcePack(cfg::ResourcePackResponse { id: 7, action })
                        .encode()
                };
                if progress {
                    let _ = client.send(&report(3));
                }
                let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
                let mut sent = 0;
                while client.send(&pong).is_ok() {
                    sent += 1;
                    if progress && sent == 25 {
                        let _ = client.send(&report(4));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            let (stream, _) = listener.accept().unwrap();
            let mut server = Connection::from_stream(stream).unwrap();
            server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
            let transport = Transport::empty();
            let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
            let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
            let mut negotiation = horizon_protocol::payload_negotiation::Negotiation::new(
                transport.local.manifest.clone(),
            );
            let mut info = ClientInformation::new(10);
            let pack = crate::server::properties::ResourcePackInfo {
                id: 7,
                url: "http://pack.invalid/pack.zip".into(),
                hash: String::new(),
                required: true,
                prompt: None,
            };
            let limits = ConfigurationLimits {
                automatic: Duration::from_secs(5),
                prompt: Duration::from_millis(300),
                pack_load: Duration::from_millis(900),
            };
            let (done, result) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let start = Instant::now();
                    let answer = offer_pack(
                        &mut io,
                        &pack,
                        &mut info,
                        &transport,
                        &mut negotiation,
                        limits,
                    );
                    let _ = done.send((answer, start.elapsed()));
                });
                let (answer, took) = result
                    .recv_timeout(Duration::from_secs(5))
                    .expect("the pack was still waiting after 5 s");
                assert_eq!(
                    answer.unwrap_err(),
                    horizon_protocol::Error::timed_out().to_string()
                );
                if progress {
                    assert!(
                        took >= Duration::from_millis(800) && took < Duration::from_millis(1300),
                        "the download's own limit, from the first report: {took:?}"
                    );
                } else {
                    assert!(
                        took < Duration::from_millis(800),
                        "the answer's limit: {took:?}"
                    );
                }
            });
        }
    }

    /// A client that keeps sending packets but never finishes a configuration step it completes
    /// by itself runs out of the steps' allowance, however often it sends.
    #[test]
    fn a_trickle_of_packets_does_not_stretch_the_configuration_steps() {
        const INTERVAL: Duration = Duration::from_millis(20);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut client = Connection::from_stream(TcpStream::connect(address).unwrap()).unwrap();
            let pong = cfg::Serverbound::Pong(cfg::Ping { id: 1 }).encode();
            while client.send(&pong).is_ok() {
                std::thread::sleep(INTERVAL);
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut server = Connection::from_stream(stream).unwrap();
        server.reader.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
        let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
        let mut io = ConfigIo::new(&mut server, Transport::empty(), events).unwrap();
        let allowance = Duration::from_millis(300);
        let mut left = allowance;
        let start = Instant::now();
        let mut read = 0;
        let ended = loop {
            let before = left;
            let packet = recv_within(&mut io, &mut left);
            assert!(start.elapsed() < Duration::from_secs(5), "never ran out");
            match packet {
                Ok(_) => {
                    read += 1;
                    assert!(left <= before, "a packet renewed the allowance");
                }
                Err(ended) => {
                    assert!(before < allowance, "successful reads spent no time");
                    break ended;
                }
            }
        };
        assert!(read > 1, "the packets were read: {read}");
        assert_eq!(ended, horizon_protocol::Error::timed_out().to_string());
        // The socket timer and the measured waits need not agree to the
        // nanosecond. There shouldn't be another packet's wait left, though.
        assert!(left < INTERVAL, "timed out with {left:?} still available");
        // Check the zero case directly while packets keep coming.
        let mut exhausted = Duration::ZERO;
        let again = recv_within(&mut io, &mut exhausted).unwrap_err();
        assert_eq!(again, horizon_protocol::Error::timed_out().to_string());
    }

    #[test]
    fn mod_refusal_translates_on_the_client_and_names_every_difference() {
        use horizon_protocol::mod_list::{Difference, VersionDifference};
        let difference = Difference {
            missing: (0..9).map(|i| format!("missing_{i} 1.0")).collect(),
            extra: vec!["extra 2.0".into()],
            changed: vec![VersionDifference {
                id: "changed".into(),
                server: "3.0".into(),
                client: "2.9".into(),
            }],
        };
        let reason = crate::lan::data::component_nbt(&mod_mismatch(&difference).component());
        let french = crate::lang::Language::load(&[], "fr_fr");
        let text = horizon_protocol::text::plain(&reason, french.map());
        assert!(text.starts_with("Vos mods ne correspondent"));
        assert!(text.contains("changed (serveur 3.0, votre version 2.9)"));
        assert!(text.contains("extra 2.0"));
        let vanilla = horizon_protocol::text::plain(&reason, &Default::default());
        assert!(vanilla.starts_with("Your mods don't match"));
        for name in &difference.missing {
            assert!(text.contains(name));
            assert!(vanilla.contains(name));
        }
    }

    /// A 26.2 client (protocol 776) compresses from `login_compression` (id 3) on and reads
    /// `login_finished` (id 2) as 26.2 lays it out: the profile and the session id, nothing after
    /// (`ClientboundLoginFinishedPacket` of 26.2; 26.4 added an options byte and moved compression
    /// after the acknowledgement).
    #[test]
    fn an_older_client_is_compressed_from_setup_on_and_sent_its_own_login_finished() {
        use std::io::{Read, Write};
        let lan = crate::lan::Lan::start_with(
            Arc::new(SyncData::empty()),
            crate::lan::NetConfig {
                listen: false,
                accept_older_clients: true,
                compression_threshold: 256,
                ..crate::lan::NetConfig::loopback(0, "Older clients".into(), 8)
            },
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, peer) = listener.accept().unwrap();
        let shared = lan.shared.clone();
        let worker = std::thread::spawn(move || {
            let c = Connection::from_stream(server).unwrap();
            let _ = super::serve_connection(c, peer, shared, None);
        });
        let frame = |body: Vec<u8>| {
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(body.len() as i32);
            w.bytes(&body);
            w.data
        };
        let mut handshake = horizon_protocol::buf::Writer::new();
        handshake.varint(0);
        handshake.varint(776);
        handshake.string("127.0.0.1");
        handshake.u16(25565);
        handshake.varint(2);
        let mut hello = horizon_protocol::buf::Writer::new();
        hello.varint(0);
        hello.string("Old");
        hello.uuid(offline_uuid("Old"));
        client.write_all(&frame(handshake.data)).unwrap();
        client.write_all(&frame(hello.data)).unwrap();
        let mut read_frame = || {
            let mut length = 0usize;
            for shift in (0..35).step_by(7) {
                let mut byte = [0u8];
                client.read_exact(&mut byte).unwrap();
                length |= usize::from(byte[0] & 0x7f) << shift;
                if byte[0] & 0x80 == 0 {
                    break;
                }
            }
            let mut body = vec![0; length];
            client.read_exact(&mut body).unwrap();
            body
        };
        // Uncompressed: id 3 and the threshold 256 as a VarInt.
        assert_eq!(read_frame(), [3, 0x80, 0x02]);
        // Compressed framing: data length 0 (under the threshold, sent as is), then the packet.
        let mut expected = horizon_protocol::buf::Writer::new();
        expected.varint(0);
        expected.varint(2);
        expected.uuid(offline_uuid("Old"));
        expected.string("Old");
        expected.varint(0);
        expected.uuid(offline_uuid("Old"));
        assert_eq!(read_frame(), expected.data);
        drop(client);
        worker.join().unwrap();
    }

    /// Having tables for Horizon to join an old server does not make the reverse direction supported.
    #[test]
    fn nbt_item_clients_are_refused_even_when_older_clients_are_enabled() {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            accept_older_clients: true,
            ..crate::lan::NetConfig::loopback(0, "Older clients".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        for protocol in [764, 765] {
            let mut c = Connection::local(lan.connect_local().unwrap());
            c.send(
                &handshake::Serverbound::Intention(handshake::Intention {
                    protocol,
                    host: "127.0.0.1".into(),
                    port: 0,
                    intent: handshake::LOGIN,
                })
                .encode(),
            )
            .unwrap();
            // If this regresses to accepting an unsupported version, its hello produces a login
            // response instead of leaving the test waiting for one the server has not sent yet.
            let _ = c.send(
                &login::Serverbound::Hello(login::ServerHello {
                    name: "Old".into(),
                    uuid: offline_uuid("Old"),
                })
                .encode(),
            );
            let (id, payload) = c.recv().unwrap();
            let login::Clientbound::Disconnect(reason) =
                login::Clientbound::decode(id, &payload).unwrap()
            else {
                panic!("protocol {protocol} was allowed into the reverse adapter")
            };
            assert!(
                reason
                    .reason_json
                    .contains("multiplayer.disconnect.incompatible"),
                "protocol {protocol}: {}",
                reason.reason_json
            );
        }
    }

    /// Logs in through `c` and answers the `LoginFinished` profile.
    fn login_profile(c: &mut Connection, name: &str) -> login::GameProfile {
        login_forwarded(c, name, &[])
    }

    /// [`login_profile`], answering a server that asks for a proxy's forwarding with `forwarded`.
    fn login_forwarded(c: &mut Connection, name: &str, forwarded: &[u8]) -> login::GameProfile {
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::CustomQuery(q) => c
                    .send(
                        &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                            transaction: q.transaction,
                            payload: Some(forwarded.to_vec()),
                        })
                        .encode(),
                    )
                    .unwrap(),
                login::Clientbound::SetupCompression(_) => {}
                login::Clientbound::LoginFinished(p) => return p.profile,
                other => panic!("unexpected login packet {other:?}"),
            }
        }
    }

    /// Behind a proxy that translates, the connection states the game's own protocol whatever the client is
    /// on. The release the proxy forwards decides whether the code of conduct is asked for: 1.21.9 (773)
    /// added the packet, so a 1.21.8 client (772) could never answer and would hold its place until the
    /// prompt runs out. The connection itself keeps the game's packet ids.
    #[test]
    fn the_code_of_conduct_is_not_asked_of_an_older_client_behind_a_proxy() {
        const SECRET: &[u8] = b"secret";
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            // Off here and on in the proxy, which reads it only when it starts: the release still counts.
            accept_older_clients: false,
            compression_threshold: -1,
            forwarding_secret: Some(SECRET.to_vec()),
            code_of_conducts: vec![("en_us".into(), "Be kind".into())],
            ..crate::lan::NetConfig::loopback(0, "Proxied".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        for (name, protocol, asked) in [
            ("Current", None, true),
            ("Newer", Some("773"), true),
            ("Older", Some("772"), false),
        ] {
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(1);
            w.string("203.0.113.9");
            w.uuid(offline_uuid(name));
            w.string(name);
            w.varint(i32::from(protocol.is_some()));
            if let Some(protocol) = protocol {
                w.string("horizon:client_protocol");
                w.string(protocol);
                w.bool(false);
            }
            let mut forwarded = forwarding::hmac_sha256(SECRET, &w.data).to_vec();
            forwarded.extend_from_slice(&w.data);

            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, peer) = listener.accept().unwrap();
            let shared = lan.shared.clone();
            let worker = std::thread::spawn(move || {
                let c = Connection::from_stream(server).unwrap();
                let _ = super::serve_connection(c, peer, shared, None);
            });
            let mut c = Connection::from_stream(stream).unwrap();
            c.reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let profile = login_forwarded(&mut c, name, &forwarded);
            assert!(profile.properties.is_empty(), "{:?}", profile.properties);
            c.send(
                &login::Serverbound::LoginAcknowledged(horizon_protocol::packets::Empty).encode(),
            )
            .unwrap();
            let got = loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode(id, &payload).unwrap() {
                    cfg::Clientbound::SelectKnownPacks(p) => c
                        .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap(),
                    cfg::Clientbound::CodeOfConduct(_) => break true,
                    cfg::Clientbound::FinishConfiguration(_) => break false,
                    cfg::Clientbound::Disconnect(d) => panic!("{name}: {:?}", d.reason),
                    _ => {}
                }
            };
            assert_eq!(got, asked, "{name}");
            drop(c);
            worker.join().unwrap();
        }
    }

    /// A login by transfer: `Ok` once the profile is told, the reason's JSON when it is turned away.
    fn transfer_login(mut c: Connection, name: &str) -> Result<(), String> {
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::TRANSFER,
            })
            .encode(),
        )
        .unwrap();
        // A server that does not accept transfers turns one away at the handshake and closes
        // (ServerHandshakePacketListenerImpl.handleIntention), so the hello may find the connection
        // gone: its disconnect is still there to read.
        let _ = c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        );
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::SetupCompression(_) => {}
                login::Clientbound::LoginFinished(_) => return Ok(()),
                login::Clientbound::Disconnect(d) => return Err(d.reason_json),
                other => panic!("unexpected login packet {other:?}"),
            }
        }
    }

    /// `serversettings/accept_transfers/set` changes what the next transfer finds, with no restart:
    /// a server that does not accept transfers turns one away, and takes it once it does.
    #[test]
    fn accepting_transfers_can_be_turned_on_and_off_live() {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            accepts_transfers: false,
            ..crate::lan::NetConfig::loopback(0, "Transfers".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let refused = transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
            .expect_err("a transfer is turned away while transfers are off");
        assert!(
            refused.contains("multiplayer.disconnect.transfers_disabled"),
            "{refused}"
        );
        lan.shared.set_accepts_transfers(true);
        transfer_login(Connection::local(lan.connect_local().unwrap()), "Alex")
            .expect("a transfer is taken once transfers are on");
        lan.shared.set_accepts_transfers(false);
        // The player of the last login is still here: a second profile tries.
        let again = transfer_login(Connection::local(lan.connect_local().unwrap()), "Steve")
            .expect_err("and turned away again once they are off");
        assert!(
            again.contains("multiplayer.disconnect.transfers_disabled"),
            "{again}"
        );
    }

    fn owner_connection(motd: &str) -> (crate::lan::Lan, Connection) {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::lan(0, motd.into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        login_profile(&mut c, "Owner");
        c.send(&login::Serverbound::LoginAcknowledged(horizon_protocol::packets::Empty).encode())
            .unwrap();
        (lan, c)
    }

    #[test]
    fn an_empty_server_checks_a_horizon_clients_extra_mods() {
        use horizon_protocol::mod_list::{self, Entry, Side};
        let (_lan, mut c) = owner_connection("Owner - World");
        let mut brand = horizon_protocol::buf::Writer::new();
        brand.string("horizon");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: brand.data,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: mod_list::CHANNEL.into(),
                data: mod_list::encode(&[Entry {
                    id: "shared_extra".into(),
                    version: "2.0".into(),
                    side: Side::Both,
                }]),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p)
                    if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                {
                    use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                    if Control::decode(&p.data).unwrap() == Control::Query {
                        c.send(
                            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                channel: CHANNEL.into(),
                                data: Control::Offer(Manifest::default()).encode().unwrap(),
                            })
                            .encode(),
                        )
                        .unwrap();
                    }
                }
                cfg::Clientbound::SelectKnownPacks(p) => c
                    .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                    .unwrap(),
                cfg::Clientbound::Disconnect(d) => {
                    assert!(
                        horizon_protocol::text::plain(&d.reason, &Default::default())
                            .contains("shared_extra 2.0")
                    );
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => panic!("extra mod was accepted"),
                _ => {}
            }
        }
    }

    /// Vanilla's `minecraft:mod_list` is a diagnostic mirror, never a gate: an
    /// empty send (what a vanilla client sends), a populated one and malformed
    /// ones are logged or ignored, and configuration finishes either way.
    #[test]
    fn vanilla_mod_list_never_blocks_configuration() {
        use horizon_protocol::mod_list::{self, VanillaEntry};

        let oversized = {
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(mod_list::VANILLA_MAX_ENTRIES as i32 + 1);
            w.data
        };
        for payload in [
            vec![0],
            mod_list::encode_vanilla(&[VanillaEntry {
                id: "example:ruby".into(),
                properties: vec![("version".into(), "1.0".into())],
            }]),
            oversized,
            vec![0xFF],
        ] {
            let (_lan, mut c) = owner_connection("Owner - World");
            let mut brand = horizon_protocol::buf::Writer::new();
            brand.string("vanilla");
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: brand.data,
                })
                .encode(),
            )
            .unwrap();
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: mod_list::VANILLA_CHANNEL.into(),
                    data: payload,
                })
                .encode(),
            )
            .unwrap();
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode(id, &payload).unwrap() {
                    cfg::Clientbound::CustomPayload(p)
                        if p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                    {
                        use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                        if Control::decode(&p.data).unwrap() == Control::Query {
                            c.send(
                                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                    channel: CHANNEL.into(),
                                    data: Control::Offer(Manifest::default()).encode().unwrap(),
                                })
                                .encode(),
                            )
                            .unwrap();
                        }
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => c
                        .send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap(),
                    cfg::Clientbound::FinishConfiguration(_) => break,
                    cfg::Clientbound::Disconnect(d) => panic!(
                        "vanilla mod list blocked configuration: {}",
                        horizon_protocol::text::plain(&d.reason, &Default::default())
                    ),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn vanilla_mod_list_summary_escapes_control_values() {
        use horizon_protocol::mod_list::VanillaEntry;

        let summary = vanilla_mod_list_summary(&[VanillaEntry {
            id: "example:ruby".into(),
            properties: vec![("version".into(), "1.0\n[forged]".into())],
        }]);
        assert_eq!(summary, r#"example:ruby{version=1.0\n[forged]}"#);
        assert!(!summary.contains('\n'));
    }

    #[test]
    fn horizon_client_raw_protocol_admission_at_known_packs() {
        for mode in [0, 1, 2] {
            let wrong_version = mode == 1;
            let compatible = mode == 2;
            let (_lan, mut c) = owner_connection("test");
            let mut brand = horizon_protocol::buf::Writer::new();
            brand.string("horizon");
            c.send(
                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                    channel: "minecraft:brand".into(),
                    data: brand.data,
                })
                .encode(),
            )
            .unwrap();
            // A client that negotiates names its build first; one from before never does.
            let client_build = "Nightly 2000-01-01 · 0000000";
            if wrong_version {
                for (channel, data) in [
                    (
                        crate::build_mismatch::CHANNEL,
                        crate::build_mismatch::encode(client_build),
                    ),
                    (
                        horizon_protocol::payload_negotiation::CHANNEL,
                        vec![0, horizon_protocol::payload_negotiation::RAW_PROTOCOL + 1],
                    ),
                ] {
                    c.send(
                        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                            channel: channel.into(),
                            data,
                        })
                        .encode(),
                    )
                    .unwrap();
                }
            }
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode(id, &payload).unwrap() {
                    cfg::Clientbound::CustomPayload(p)
                        if compatible
                            && p.channel == horizon_protocol::payload_negotiation::CHANNEL =>
                    {
                        use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
                        if Control::decode(&p.data).unwrap() == Control::Query {
                            c.send(
                                &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                                    channel: CHANNEL.into(),
                                    data: Control::Offer(Manifest::default()).encode().unwrap(),
                                })
                                .encode(),
                            )
                            .unwrap();
                        }
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => {
                        let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                    }
                    cfg::Clientbound::Disconnect(d) => {
                        assert!(!compatible, "compatible empty Horizon peer refused");
                        let text = horizon_protocol::text::plain(&d.reason, &Default::default());
                        assert!(text.contains(if wrong_version {
                            "protocol version"
                        } else {
                            "missing response"
                        }));
                        // The reason says which builds met, and that an older client updates.
                        let server = crate::build_mismatch::this_build();
                        assert!(
                            text.starts_with(&format!("This server runs Horizon {server}; ")),
                            "{text}"
                        );
                        if wrong_version {
                            assert!(
                                text.contains(&format!("your game is Horizon {client_build}."))
                            );
                        } else {
                            assert!(text.contains(
                                "your game is an older Horizon build. Update your game to join."
                            ));
                        }
                        break;
                    }
                    cfg::Clientbound::FinishConfiguration(_) => {
                        assert!(compatible, "old Horizon client admitted");
                        c.send(
                            &cfg::Serverbound::FinishConfiguration(
                                horizon_protocol::packets::Empty,
                            )
                            .encode(),
                        )
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn raw_payload_peer_admission_over_memory_configuration() {
        use horizon_protocol::payload_negotiation::{
            CHANNEL, Control, Flow, Manifest, RegistrationPhase,
        };
        for optional in [true, false] {
            let (lan, mut c) = owner_connection("test");
            let mut builder = Manifest::builder();
            for n in 0..500 {
                builder
                    .register(
                        RegistrationPhase::Play,
                        &format!("example:payload_{n:04}_with_long_name"),
                        Flow::ToServer,
                        "version_long_enough_for_large_offer",
                        optional,
                    )
                    .unwrap();
            }
            let offer = Control::Offer(builder.finish().unwrap()).encode().unwrap();
            assert!(offer.len() > 32_767);
            // A query followed by an offer crosses the server's known-pack request.
            for data in [Control::Query.encode().unwrap(), offer] {
                c.send(
                    &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                        channel: CHANNEL.into(),
                        data,
                    })
                    .encode(),
                )
                .unwrap();
            }
            let mut saw_offer = false;
            loop {
                let (id, payload) = c.recv().unwrap();
                match cfg::Clientbound::decode_with_payload_codecs(
                    id,
                    &payload,
                    &lan.shared.payload_local.codecs,
                )
                .unwrap()
                {
                    cfg::Clientbound::CustomPayload(p) if p.channel == CHANNEL => {
                        if matches!(Control::decode(&p.data).unwrap(), Control::Offer(_)) {
                            saw_offer = true;
                        }
                    }
                    cfg::Clientbound::SelectKnownPacks(p) => {
                        // A required unmatched Offer is refused as soon as it is read.
                        // The disconnect can close the peer before this crossed ACK;
                        // still read and assert that named refusal below.
                        let sent = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                        if optional {
                            sent.unwrap();
                        }
                    }
                    cfg::Clientbound::Disconnect(d) => {
                        assert!(!optional);
                        assert!(
                            horizon_protocol::text::plain(&d.reason, &Default::default())
                                .contains("example:payload_")
                        );
                        break;
                    }
                    cfg::Clientbound::FinishConfiguration(_) => {
                        assert!(optional && saw_offer);
                        c.send(
                            &cfg::Serverbound::FinishConfiguration(
                                horizon_protocol::packets::Empty,
                            )
                            .encode(),
                        )
                        .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn vanilla_configuration_does_not_disclose_horizon_mods() {
        let (_lan, mut c) = owner_connection("Owner - World");
        let mut data = horizon_protocol::buf::Writer::new();
        data.string("vanilla");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: data.data,
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::CustomPayload(p) => {
                    assert_ne!(p.channel, horizon_protocol::mod_list::CHANNEL);
                }
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap();
                }
                cfg::Clientbound::Disconnect(d) => panic!("unexpected refusal: {:?}", d.reason),
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(
                        &cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty)
                            .encode(),
                    )
                    .unwrap();
                    break;
                }
                _ => {}
            }
        }
    }

    /// `PlayerRef::client_brand` documents an empty brand for a client that sent none, which a
    /// mod needs to tell it from a vanilla one.
    #[test]
    fn a_client_that_sends_no_brand_joins_with_none() {
        let (lan, mut c) = owner_connection("Owner - World");
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap();
                }
                cfg::Clientbound::FinishConfiguration(_) => break,
                _ => {}
            }
        }
        c.send(&cfg::Serverbound::FinishConfiguration(horizon_protocol::packets::Empty).encode())
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let brand = loop {
            let joined = lan
                .poll()
                .into_iter()
                .find_map(|receipt| match receipt.into_parts() {
                    (crate::lan::NetEvent::Joined(joined), _) => Some(joined.brand),
                    _ => None,
                });
            if let Some(brand) = joined {
                break brand;
            }
            assert!(std::time::Instant::now() < deadline, "no join");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(brand, "");
    }

    #[test]
    fn a_malformed_mod_list_gets_a_disconnect_reason() {
        use horizon_protocol::mod_list;
        let (_lan, mut c) = owner_connection("Owner - World");
        let mut brand = horizon_protocol::buf::Writer::new();
        brand.string("horizon");
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "minecraft:brand".into(),
                data: brand.data,
            })
            .encode(),
        )
        .unwrap();
        let mut malformed = mod_list::encode(&[]);
        malformed.push(0); // Trailing bytes: the list is refused whole, not read as empty.
        c.send(
            &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: mod_list::CHANNEL.into(),
                data: malformed,
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &payload).unwrap() {
                // The server may refuse the list and close before these replies land, so a
                // failed reply send is not the test's concern: the Disconnect below is.
                cfg::Clientbound::SelectKnownPacks(p) => {
                    let _ = c.send(&cfg::Serverbound::SelectKnownPacks(p).encode());
                }
                cfg::Clientbound::Disconnect(d) => {
                    let text = horizon_protocol::text::plain(&d.reason, &Default::default());
                    assert!(text.contains("couldn't be read"));
                    assert!(text.contains("trailing bytes"));
                    break;
                }
                cfg::Clientbound::FinishConfiguration(_) => panic!("malformed list was accepted"),
                _ => {}
            }
        }
    }

    #[test]
    fn payloads_and_suggestions_past_vanillas_limits_are_malformed() {
        let payload = |len: usize| {
            play::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "a:b".into(),
                data: vec![0; len],
            })
        };
        let decode = |packet: play::Serverbound| {
            let encoded = packet.encode();
            play::Serverbound::decode(
                horizon_protocol::ids::play::serverbound::CUSTOM_PAYLOAD,
                &encoded[1..],
            )
        };
        assert!(decode(payload(32_767)).is_ok());
        assert!(decode(payload(32_768)).is_err());
        let config = |len: usize| {
            cfg::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: "a:b".into(),
                data: vec![0; len],
            })
            .encode()
        };
        // The body after the packet's one-byte VarInt id.
        let id = horizon_protocol::ids::configuration::serverbound::CUSTOM_PAYLOAD;
        assert!(cfg::Serverbound::decode(id, &config(32_767)[1..]).is_ok());
        assert!(cfg::Serverbound::decode(id, &config(32_768)[1..]).is_err());
        let suggestion = |len: usize| {
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(7);
            w.string(&"a".repeat(len));
            play::Serverbound::Unknown(COMMAND_SUGGESTION, w.data)
        };
        assert!(checked_play(suggestion(32500)).is_ok());
        assert!(checked_play(suggestion(32501)).is_err());
    }

    #[test]
    fn prompts_become_the_components_vanilla_sends() {
        let tag = |json: &str| {
            let tag = component_tag(&crate::server::json::parse(json, true).unwrap());
            component_json(&tag)
        };
        assert_eq!(tag(r#"{"text":"Hi"}"#), r#""Hi""#);
        assert_eq!(tag(r#""Hi""#), r#""Hi""#);
        assert_eq!(
            tag(r#"["Hi ",{"text":"there","bold":true}]"#),
            r#"{"text":"Hi ","extra":[{"text":"there","bold":true}]}"#
        );
        assert_eq!(
            tag(r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#),
            r#"{"translate":"a","with":["b",{"text":"c","color":"red"}]}"#
        );
    }

    /// The owner's login never waits on the profile fetch, even one that
    /// never answers, and carries no properties.
    #[test]
    fn the_owners_login_never_waits_on_the_profile_fetch() {
        let (_hold, never) = channel::<()>();
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            owner_profile: Some(Arc::new(crate::lan::OwnerProfile::new(move || {
                let _ = never.recv();
                Vec::new()
            }))),
            ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let start = Instant::now();
        let owner = login_profile(
            &mut Connection::local(lan.connect_local().unwrap()),
            "Owner",
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(owner.uuid, offline_uuid("Owner"));
        assert!(owner.properties.is_empty());
    }

    /// `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
    /// logs in as `getSingleplayerProfile`'s UUID, not the offline one its name makes;
    /// anyone else through memory keeps the offline profile.
    #[test]
    fn the_integrated_owners_login_is_the_singleplayer_profile() {
        let owner_uuid = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".into(), owner_uuid)),
            ..crate::lan::NetConfig::loopback(0, "Owner - World".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let owner = login_profile(
            &mut Connection::local(lan.connect_local().unwrap()),
            "Owner",
        );
        assert_eq!(owner.uuid, owner_uuid);
        let guest = login_profile(&mut Connection::local(lan.connect_local().unwrap()), "Alex");
        assert_eq!(guest.uuid, offline_uuid("Alex"));
    }

    /// Logs "Alex" in over memory up to `LoginFinished`; returns the server (kept alive by the
    /// caller), the connection and the lines the server's log writes (en_us's text for the one key
    /// the refusals use).
    fn alex_logged_in() -> (crate::lan::Lan, Connection, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let into = lines.clone();
        let mut lang = horizon_protocol::text::Language::new();
        lang.insert(
            "multiplayer.disconnect.unexpected_query_response".into(),
            "Unexpected custom data from client".into(),
        );
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            log: Some(crate::lan::NetLog {
                write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                lang: Arc::new(lang),
                log_ips: false,
            }),
            ..crate::lan::NetConfig::loopback(0, "Stray packets".into(), 8)
        };
        let lan =
            crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config)
                .unwrap();
        let mut c = Connection::local(lan.connect_local().unwrap());
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
        )
        .unwrap();
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: "Alex".into(),
                uuid: offline_uuid("Alex"),
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            match login::Clientbound::decode(id, &payload).unwrap() {
                login::Clientbound::SetupCompression(_) => {}
                login::Clientbound::LoginFinished(_) => break,
                other => panic!("unexpected login packet {other:?}"),
            }
        }
        (lan, c, lines)
    }

    /// `alex_logged_in`, then sends `stray` if there is one and `LoginAcknowledged` (so a server
    /// that lets the stray packet pass goes on to configuration instead of waiting for the next
    /// packet), and returns the server's next packet with the lines its log has written so far.
    fn login_with_stray_packet(
        stray: Option<login::Serverbound>,
    ) -> ((i32, Vec<u8>), Arc<Mutex<Vec<String>>>) {
        let (_lan, mut c, lines) = alex_logged_in();
        if let Some(stray) = stray {
            c.send(&stray.encode()).unwrap();
        }
        // A server that has already refused the login may have closed the connection.
        let _ = c.send(&login::Serverbound::LoginAcknowledged(Empty).encode());
        (c.recv().unwrap(), lines)
    }

    /// `ServerCommonPacketListenerImpl.handleCookieResponse` in the configuration state: this
    /// server sends no cookie request there, so an answer is unexpected and ends the connection
    /// with a configuration disconnect, before the player joins. `after` is the clientbound
    /// packet the client waits for before it sends the cookie response (it answers the known packs
    /// on the way).
    fn assert_cookie_refused_in_configuration(after: i32) {
        use horizon_protocol::ids::configuration::clientbound::{DISCONNECT, SELECT_KNOWN_PACKS};
        let (_lan, mut c, lines) = alex_logged_in();
        c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
            .unwrap();
        loop {
            let (id, payload) = c.recv().unwrap();
            if id == after {
                break;
            }
            assert_ne!(id, DISCONNECT, "refused before the cookie response");
            // Like a vanilla client: the known packs offered are the ones it knows.
            if id == SELECT_KNOWN_PACKS {
                let cfg::Clientbound::SelectKnownPacks(offer) =
                    cfg::Clientbound::decode(id, &payload).unwrap()
                else {
                    panic!("not the known packs")
                };
                c.send(&cfg::Serverbound::SelectKnownPacks(offer).encode())
                    .unwrap();
            }
        }
        c.send(
            &cfg::Serverbound::CookieResponse(cfg::CookieResponse {
                key: "horizon:test".into(),
                payload: None,
            })
            .encode(),
        )
        .unwrap();
        loop {
            let (id, payload) = c.recv().expect("the server closed without a disconnect");
            if id != DISCONNECT {
                continue;
            }
            let cfg::Clientbound::Disconnect(reason) =
                cfg::Clientbound::decode(id, &payload).unwrap()
            else {
                panic!("not a configuration disconnect")
            };
            assert_eq!(
                format!("{:?}", reason.reason),
                format!(
                    "{:?}",
                    translatable("multiplayer.disconnect.unexpected_query_response", &[])
                ),
            );
            break;
        }
        let user = "Alex (<ip address withheld>)";
        let expected = [
            format!("Disconnecting {user}: Unexpected custom data from client"),
            format!("{user} lost connection: Unexpected custom data from client"),
        ];
        let until = Instant::now() + Duration::from_secs(10);
        while lines.lock().unwrap().len() < expected.len() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*lines.lock().unwrap(), expected);
    }

    #[test]
    fn a_configuration_cookie_response_before_the_known_packs_disconnects_the_client() {
        use horizon_protocol::ids::configuration::clientbound::SELECT_KNOWN_PACKS;
        assert_cookie_refused_in_configuration(SELECT_KNOWN_PACKS);
    }

    #[test]
    fn a_configuration_cookie_response_while_it_finishes_disconnects_the_client() {
        use horizon_protocol::ids::configuration::clientbound::FINISH_CONFIGURATION;
        assert_cookie_refused_in_configuration(FINISH_CONFIGURATION);
    }

    /// `ServerLoginPacketListenerImpl.handleCustomQueryPacket` and `handleCookieResponse`: this
    /// server sends no login query and no cookie request, so an answer to either is unexpected and
    /// ends the login with `ServerCommonPacketListenerImpl.DISCONNECT_UNEXPECTED_QUERY`, before
    /// configuration starts.
    fn assert_unexpected_query_refused(stray: login::Serverbound) {
        use horizon_protocol::ids::login::clientbound::LOGIN_DISCONNECT;
        let ((id, payload), lines) = login_with_stray_packet(Some(stray));
        assert_eq!(
            id, LOGIN_DISCONNECT,
            "the login went on: the server sent packet {id}"
        );
        let login::Clientbound::Disconnect(reason) =
            login::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("not a login disconnect")
        };
        assert_eq!(
            reason.reason_json,
            r#"{"translate":"multiplayer.disconnect.unexpected_query_response"}"#
        );
        // The refusal is logged as vanilla's `disconnect` does, then the loss of the connection.
        let user = "Alex (<ip address withheld>)";
        let expected = [
            format!("Disconnecting {user}: Unexpected custom data from client"),
            format!("{user} lost connection: Unexpected custom data from client"),
        ];
        let until = Instant::now() + Duration::from_secs(10);
        while lines.lock().unwrap().len() < expected.len() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*lines.lock().unwrap(), expected);
    }

    #[test]
    fn a_login_query_answer_nobody_asked_for_disconnects_the_client() {
        assert_unexpected_query_refused(login::Serverbound::CustomQueryAnswer(
            login::CustomQueryAnswer {
                transaction: 1,
                payload: Some(vec![1, 2, 3]),
            },
        ));
    }

    #[test]
    fn a_login_cookie_response_nobody_asked_for_disconnects_the_client() {
        assert_unexpected_query_refused(login::Serverbound::CookieResponse(
            login::CookieResponse {
                key: "horizon:test".into(),
                payload: None,
            },
        ));
    }

    /// The same login with nothing stray goes on to configuration: its first packet is the brand.
    #[test]
    fn a_login_with_nothing_stray_reaches_configuration() {
        use horizon_protocol::ids::configuration::clientbound::CUSTOM_PAYLOAD;
        let ((id, _), _) = login_with_stray_packet(None);
        assert_eq!(id, CUSTOM_PAYLOAD);
    }

    fn unpack(out: Out) -> Vec<Vec<u8>> {
        match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => vec![b"disconnect".to_vec()],
        }
    }

    fn bodies(rx: &std::sync::mpsc::Receiver<Out>) -> Vec<Vec<Vec<u8>>> {
        rx.try_iter().map(unpack).collect()
    }

    #[test]
    fn packets_sent_after_a_posted_tick_follow_it() {
        let (tx, rx) = channel();
        let (tx2, rx2) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let other = PlayerSender::new(tx2, Arc::default());
        for round in 0..50u8 {
            let holding = Holding::start();
            sender.send(vec![round, 1]);
            sender.send(vec![round, 2]);
            other.send(vec![round]);
            drop(holding);
            flush_all([&sender, &other]);
            sender.send(vec![round, 3]);
            let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
            assert_eq!(next(), [vec![round, 1], vec![round, 2]]);
            assert_eq!(next(), [vec![round, 3]]);
            let got = unpack(rx2.recv_timeout(Duration::from_secs(10)).unwrap());
            assert_eq!(got, [vec![round]]);
        }
        let holding = Holding::start();
        sender.send(vec![9]);
        drop(holding);
        flush_all([&sender]);
        sender.disconnect(horizon_core::nbt::Tag::Byte(0));
        let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(next(), [vec![9]]);
        assert_eq!(next(), [b"disconnect".to_vec()]);
        // Nothing sent twice.
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn staged_packets_wait_for_the_ruling_and_keep_their_order() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let _watch = crate::lan::outgoing_watch::test_lock();
        crate::lan::outgoing_watch::watch(&[120], true);
        // Packet 1 is not watched and goes out at once; 120 is, and 3 and 4 wait behind it.
        for body in [vec![1u8], vec![120, 2], vec![3], vec![4]] {
            sender.send(body);
        }
        crate::lan::outgoing_watch::watch(&[120], false);
        assert_eq!(
            unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap()),
            [vec![1]]
        );
        assert!(sender.staging());
        // Neither the tick's flush nor another flush hands over a packet nobody ruled on.
        flush_all([&sender]);
        sender.flush();
        assert!(rx.try_recv().is_err());
        let staged = sender.take_staged();
        assert_eq!(staged.len(), 3);
        // A packet a mod sends while ruling goes behind the ruled ones.
        sender.send(vec![9]);
        let rulings = [
            Ruling::Cancel,
            Ruling::Replace(vec![3, 7, 7, 7]),
            Ruling::Keep,
        ];
        sender.release_ruled(staged.into_iter().zip(rulings));
        let got = unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(got, [vec![3, 7, 7, 7], vec![4], vec![9]]);
        assert!(rx.try_recv().is_err());
        assert!(!sender.staging(), "the ruling ended it");
        // Packets go out as before.
        sender.send(vec![5]);
        assert_eq!(
            unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap()),
            [vec![5]]
        );
    }

    /// A packet sent while a mod's hook runs is marked, so the mod's `server_packet` can tell its
    /// own sends from the server's; one sent outside any hook is not.
    #[test]
    fn staged_packets_say_whether_a_mod_sent_them() {
        let (tx, _rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let _watch = crate::lan::outgoing_watch::test_lock();
        crate::lan::outgoing_watch::watch(&[121], true);
        sender.send(vec![121, 1]);
        {
            let _hook =
                mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                    id: "marks",
                    hook: "test",
                    part: None,
                });
            sender.send(vec![2]);
            sender.send_many([vec![3u8], vec![4]]);
        }
        sender.send(vec![5]);
        crate::lan::outgoing_watch::watch(&[121], false);
        let marks: Vec<bool> = sender.take_staged().iter().map(Body::is_from_mod).collect();
        assert_eq!(marks, [false, true, true, true, false]);
        // The mark does not change the bytes.
        assert_eq!(Body::from(vec![7]).marked(true), vec![7u8]);
        assert!(!Body::shared(vec![7]).marked(false).is_from_mod());
    }

    /// A watched id inside a `send_many` batch starts staging like a lone send: the whole batch
    /// waits for the ruling in order. A batch without watched ids goes out untouched.
    #[test]
    fn send_many_stages_watched_packets_in_order() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        let _watch = crate::lan::outgoing_watch::test_lock();
        crate::lan::outgoing_watch::watch(&[125], true);
        let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        {
            let _holding = Holding::start();
            // No watched id: nothing is staged.
            sender.send_many([vec![7u8], vec![8]]);
            sender.send_many(Vec::<Vec<u8>>::new());
        }
        flush_all([&sender]);
        assert_eq!(next(), [vec![7], vec![8]]);
        assert!(!sender.staging());
        {
            let _holding = Holding::start();
            // The watched id sits in the middle; the packets before and after it wait too.
            sender.send_many([vec![1u8], vec![125, 9], vec![2], vec![126, 3]]);
        }
        flush_all([&sender]);
        assert!(sender.staging());
        assert!(rx.try_recv().is_err());
        let staged = sender.take_staged();
        assert_eq!(
            staged.iter().map(|b| b.to_vec()).collect::<Vec<_>>(),
            [vec![1u8], vec![125, 9], vec![2], vec![126, 3]]
        );
        sender.release_ruled(staged.into_iter().map(|b| (b, Ruling::Keep)));
        assert_eq!(next(), [vec![1], vec![125, 9], vec![2], vec![126, 3]]);
        assert!(!sender.staging());
        // The connection sends batches as before once nothing is watched.
        crate::lan::outgoing_watch::watch(&[125], false);
        {
            let _holding = Holding::start();
            sender.send_many([vec![4u8], vec![125, 5]]);
        }
        flush_all([&sender]);
        assert_eq!(next(), [vec![4], vec![125, 5]]);
    }

    #[test]
    fn a_disconnect_hands_over_staged_packets_first() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        sender.set_staging(true);
        sender.send(vec![6]);
        assert!(rx.try_recv().is_err());
        sender.disconnect(horizon_core::nbt::Tag::Byte(0));
        let next = || unpack(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        assert_eq!(next(), [vec![6]]);
        assert_eq!(next(), [b"disconnect".to_vec()]);
    }

    #[test]
    fn shared_frames_are_the_frames_compressed_here() {
        use horizon_protocol::frame;
        let frames = SharedFrames::new(usize::MAX);
        let a: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 13) as u8).collect();
        let mut b = a.clone();
        b[20_000] ^= 1;
        for (body, threshold) in [(&a, 256), (&b, 256), (&a, 256), (&a, 64), (&b, 256)] {
            let shared = frames.contents(body, threshold, true).unwrap();
            assert_eq!(*shared, *frame::contents(body, Some(threshold)).unwrap());
        }
        // One frame per body and threshold.
        assert_eq!(frames.frames.lock().unwrap().frames.len(), 3);
    }

    /// Senders asking for the same body at once share one compression: they
    /// all get the frame the first made.
    #[test]
    fn a_body_compressed_now_is_not_compressed_again() {
        let frames = SharedFrames::new(usize::MAX);
        let body: Vec<u8> = (0..400_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let start = std::sync::Barrier::new(8);
        let made: Vec<Arc<[u8]>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        frames.contents(&body, 256, true).unwrap()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(made.iter().all(|m| Arc::ptr_eq(m, &made[0])));
        let cache = frames.frames.lock().unwrap();
        assert_eq!(cache.frames.len(), 1);
        assert_eq!(cache.bytes, made[0].len());
    }

    /// With the policy in charge, a frame nobody asks for goes after its time, the idle one
    /// short, and the frame is the same bytes as one made on its own.
    #[test]
    fn adaptive_shared_frames_age_out_what_nobody_asks_for() {
        let mut frames = SharedFrames::new(usize::MAX);
        frames.adaptive = true;
        let want = SharedFrames::new(usize::MAX)
            .contents(&[3; 9000], 256, true)
            .unwrap();
        assert_eq!(frames.contents(&[3; 9000], 256, true).unwrap(), want);
        frames.contents(&[4; 9000], 256, true).unwrap();
        {
            let mut cache = frames.cache();
            assert_eq!(cache.frames.len(), 2);
            // A day without being asked for.
            for entry in cache.frames.values_mut() {
                entry.made = entry.made.wrapping_sub(86_400_000);
                entry.asked = entry.made;
            }
            frames.evict(&mut cache);
            assert!(cache.frames.is_empty() && cache.order.is_empty());
            assert_eq!(cache.bytes, 0);
        }
        // Made again when asked again.
        assert_eq!(frames.contents(&[3; 9000], 256, true).unwrap(), want);
    }

    #[test]
    fn shared_frames_keep_the_newest_within_their_limit() {
        let first = SharedFrames::new(0)
            .contents(&[1; 9000], 256, true)
            .unwrap()
            .len();
        let frames = SharedFrames::new(first * 2);
        for n in 0..5u8 {
            frames.contents(&[n; 9000], 256, true).unwrap();
        }
        let cache = frames.frames.lock().unwrap();
        assert!((1..=2).contains(&cache.frames.len()));
        assert_eq!(cache.order.len(), cache.frames.len());
        assert_eq!(
            cache.bytes,
            cache
                .frames
                .values()
                .map(|f| f.frame.get().unwrap().as_ref().unwrap().len())
                .sum::<usize>()
        );
        assert!(cache.bytes <= first * 2);
    }

    #[test]
    fn held_packets_go_together_and_in_order() {
        let (tx, rx) = channel();
        let sender = PlayerSender::new(tx, Arc::default());
        sender.send(vec![1]);
        assert_eq!(bodies(&rx), [vec![vec![1]]]);
        let holding = Holding::start();
        sender.send(vec![2]);
        sender.send(vec![3]);
        assert!(bodies(&rx).is_empty());
        drop(holding);
        // A packet sent after the tick still follows the held ones.
        sender.send(vec![4]);
        assert_eq!(bodies(&rx), [vec![vec![2], vec![3]], vec![vec![4]]]);
        let holding = Holding::start();
        sender.send(vec![5]);
        sender.disconnect(horizon_core::nbt::Tag::Byte(0));
        drop(holding);
        sender.flush();
        assert_eq!(bodies(&rx), [vec![vec![5]], vec![b"disconnect".to_vec()]]);
        assert_eq!(
            sender.pending.load(Ordering::Relaxed),
            5 + 10 * std::mem::size_of::<io_pool::Queued>()
        );
    }

    /// `handleUseItemOn` and `handleUseItem`: `ackBlockChangesUpTo(sequence)` throws on a negative
    /// sequence before the handler does anything, and the server only logs it, so such a packet
    /// does nothing and its sender stays. One with a sequence of 0 or more goes on to the hub.
    #[test]
    fn a_use_with_a_negative_sequence_is_dropped_before_the_hub() {
        use horizon_protocol::ids::play::serverbound::{USE_ITEM, USE_ITEM_ON};
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Sequence".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let mut c = test_play_conn(&lan, 1, 2, None);
        // The bodies after the packets' one-byte VarInt ids.
        let packets = |sequence: i32| {
            [
                (
                    USE_ITEM,
                    play::Serverbound::UseItem(play::UseItem {
                        hand: 0,
                        sequence,
                        yaw: 0.0,
                        pitch: 0.0,
                    })
                    .encode(),
                ),
                (
                    USE_ITEM_ON,
                    play::Serverbound::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: [0, 64, 0],
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    })
                    .encode(),
                ),
            ]
        };
        let forwarded = |lan: &crate::lan::Lan| {
            let events = lan.poll();
            events
                .into_iter()
                .map(|receipt| receipt.into_parts().0)
                .filter(|e| matches!(e, crate::lan::NetEvent::Packet(..)))
                .count()
        };
        for sequence in [-1, i32::MIN] {
            for (id, packet) in packets(sequence) {
                assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
            }
        }
        assert_eq!(forwarded(&lan), 0, "a negative sequence reached the hub");
        for sequence in [0, 7] {
            for (id, packet) in packets(sequence) {
                assert!(matches!(c.packet(id, packet[1..].to_vec()), Verdict::Go));
            }
        }
        assert_eq!(forwarded(&lan), 4);
    }

    /// A Horizon client's far terrain requests are answered on its connection's thread: they
    /// never reach the hub, and past the limits they disconnect the player.
    #[test]
    fn far_terrain_requests_are_answered_on_the_connection_not_the_tick() {
        use horizon_protocol::ids::play::serverbound::CUSTOM_PAYLOAD;
        #[derive(Default)]
        struct Tap(Mutex<Vec<Vec<u8>>>);
        impl crate::lod_net::Wire for Tap {
            fn send(&self, data: Vec<u8>) {
                self.0.lock().unwrap().push(data);
            }
            fn backlog(&self) -> usize {
                0
            }
        }
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let service = crate::lod_net::Service::with_workers(64, Vec::new(), 1);
        let tap = Arc::new(Tap::default());
        let seat = service.front().seat(1, tap.clone());
        // A level with no far terrain, so that a request is refused on the spot.
        seat.settle([0.0; 3], "minecraft:overworld", None, None);
        let mut c = PlayConn {
            far: Some(seat),
            ..test_play_conn(&lan, 1, 2, None)
        };
        let lod = |data: Vec<u8>| {
            let packet = play::Serverbound::CustomPayload(cfg::CustomPayload {
                channel: crate::lod_net::CHANNEL.into(),
                data,
            })
            .encode();
            // The body after the packet's one-byte VarInt id.
            assert_eq!(packet[0] as i32, CUSTOM_PAYLOAD);
            packet[1..].to_vec()
        };
        let ask = crate::lod_net::Request {
            id: 41,
            x: 0,
            z: 0,
            stride: 1,
            approximate: false,
        };
        assert!(matches!(
            c.packet(CUSTOM_PAYLOAD, lod(ask.encode())),
            Verdict::Go
        ));
        assert_eq!(*tap.0.lock().unwrap(), [crate::lod_net::refusal(41)]);
        assert_eq!(
            lan.poll()
                .into_iter()
                .map(|receipt| receipt.into_parts().0)
                .filter(|e| matches!(e, crate::lan::NetEvent::Packet(..)))
                .count(),
            0,
            "a far terrain request reached the hub"
        );
        // Requests it never sends, over and over: disconnected.
        let verdicts: Vec<bool> = (0..crate::lod_net::STRIKES)
            .map(|_| {
                matches!(
                    c.packet(CUSTOM_PAYLOAD, lod(b"junk".to_vec())),
                    Verdict::Kick(..)
                )
            })
            .collect();
        assert_eq!(verdicts.iter().filter(|kicked| **kicked).count(), 1);
        assert!(verdicts[crate::lod_net::STRIKES as usize - 1]);
    }

    /// A far terrain kick's hook reason keeps its text with no log
    /// (`NetConfig::lan`'s default, `Hub::english`'s fallback) and with one
    /// (the log's language), as the old `Hub::kick` path gave it.
    #[test]
    fn a_far_terrain_kick_keeps_its_reason_with_and_without_a_log() {
        let key = "multiplayer.disconnect.invalid_packet";
        // Without a log: the fallback renders the key itself, not "".
        let lan = crate::lan::Lan::start_with(
            Arc::new(SyncData::empty()),
            crate::lan::NetConfig {
                announce: false,
                listen: false,
                ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
            },
        )
        .unwrap();
        let (reason, text) = far_terrain_exceeded(&lan.shared, "Alex");
        assert_eq!(text, key);
        assert_eq!(
            horizon_protocol::text::plain(&reason, &Default::default()),
            key
        );
        // With a log: the log's language renders it, and the line is written.
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let into = lines.clone();
        let mut lang = horizon_protocol::text::Language::new();
        lang.insert(key.into(), "Invalid packet (test)".into());
        let lan = crate::lan::Lan::start_with(
            Arc::new(SyncData::empty()),
            crate::lan::NetConfig {
                announce: false,
                listen: false,
                log: Some(crate::lan::NetLog {
                    write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                    lang: Arc::new(lang),
                    log_ips: false,
                }),
                ..crate::lan::NetConfig::loopback(0, "Far".into(), 8)
            },
        )
        .unwrap();
        let (reason, text) = far_terrain_exceeded(&lan.shared, "Alex");
        assert_eq!(text, "Invalid packet (test)");
        assert_eq!(
            horizon_protocol::text::plain(&reason, &Default::default()),
            key
        );
        assert_eq!(
            *lines.lock().unwrap(),
            ["Alex broke the far terrain limits"]
        );
    }

    /// A client that answers no keep-alive is timed out 30 s after the last
    /// one it answered was sent (or after joining).
    #[test]
    fn a_silent_client_times_out() {
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
        let watch = |start, answered| KeepAliveWatch {
            start,
            alive: Arc::new(AtomicI64::new(answered)),
        };
        assert!(!watch(ago(29), -1).timed_out());
        assert!(watch(ago(31), -1).timed_out());
        // Answered the keep-alive sent 15 s in: fine until 45 s.
        assert!(!watch(ago(44), 15_000).timed_out());
        assert!(watch(ago(46), 15_000).timed_out());
    }

    #[test]
    fn a_rate_over_the_limit_kicks() {
        let t0 = Instant::now();
        let second = Duration::from_secs(1);
        // Off at 0 (and below).
        assert!(PacketRate::new(0, t0).is_none());
        assert!(PacketRate::new(-1, t0).is_none());
        let mut rate = PacketRate::new(10, t0).unwrap();
        // 15 packets inside the first second average 3.75 at the tick.
        for _ in 0..15 {
            assert_eq!(rate.received(t0), None);
        }
        assert_eq!(rate.received(t0 + second), None);
        // 50 a second averages 12.5: over a limit of 10 at the first tick.
        let mut rate = PacketRate::new(10, t0).unwrap();
        for _ in 0..50 {
            rate.received(t0);
        }
        assert_eq!(rate.received(t0 + second), Some(12.5));
    }

    #[test]
    fn an_idle_gap_decays_without_a_loop() {
        let t0 = Instant::now();
        let mut rate = PacketRate {
            limit: 100.0,
            received: 0,
            average: 40.0,
            next: t0,
        };
        // Ten seconds later: one tick (0 packets: 40 * 0.75 = 30), then ten
        // more packetless decays — ~1.69 — with `next` past now.
        assert_eq!(rate.received(t0 + Duration::from_secs(10)), None);
        assert!(rate.average > 1.5 && rate.average < 2.0, "{}", rate.average);
        assert!(rate.next > t0 + Duration::from_secs(10));
    }

    /// `ServerCommonPacketListenerImpl.handleKeepAlive`: an answer to the
    /// pending keep-alive with its id counts (and times the round trip); any
    /// other answer, or one with nothing pending, disconnects the player with
    /// `disconnect.timeout`, unless they are the singleplayer owner. A refused
    /// answer must not count as "alive" either.
    #[test]
    fn a_keep_alive_that_is_not_the_pending_one_disconnects_all_but_the_owner() {
        use horizon_protocol::ids::play::serverbound::KEEP_ALIVE;
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".to_owned(), 1)),
            ..crate::lan::NetConfig::loopback(0, "KeepAlive".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let conn = |uuid: u128, pending: Option<i64>| test_play_conn(&lan, 1, uuid, pending);
        let answer = |c: &mut PlayConn, id: i64| c.packet(KEEP_ALIVE, id.to_be_bytes().to_vec());
        // The pending one: accepted.
        let mut c = conn(2, Some(7));
        assert!(matches!(answer(&mut c, 7), Verdict::Go));
        assert!(c.sent_at.is_none());
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), 7);
        // Another id while one is pending: kicked, and not counted as alive.
        let mut c = conn(2, Some(7));
        assert!(matches!(answer(&mut c, 8), Verdict::Kick(..)));
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
        assert!(c.sent_at.is_some());
        // Nothing pending: kicked.
        let mut c = conn(2, None);
        assert!(matches!(answer(&mut c, 7), Verdict::Kick(..)));
        // The singleplayer owner is never disconnected for it, nor counted alive.
        let mut c = conn(1, Some(7));
        assert!(matches!(answer(&mut c, 8), Verdict::Go));
        assert_eq!(c.watch.alive.load(Ordering::Relaxed), -1);
        // keepConnectionAlive: a due keep-alive goes to another player, never to the owner.
        let mut c = conn(2, None);
        assert!(c.payload_tick(Instant::now()).is_some());
        assert!(c.sent_at.is_some());
        let mut c = conn(1, None);
        assert!(c.payload_tick(Instant::now()).is_none());
        assert!(c.sent_at.is_none());
    }

    /// `ServerCommonPacketListenerImpl.handleCookieResponse`: the server asks for no cookie, so a
    /// response is always unexpected and disconnects with `DISCONNECT_UNEXPECTED_QUERY`, for the
    /// singleplayer owner too (unlike a keep-alive).
    #[test]
    fn a_cookie_response_in_play_disconnects_the_player() {
        use horizon_protocol::ids::play::serverbound::{CLIENT_TICK_END, COOKIE_RESPONSE};
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".to_owned(), 1)),
            ..crate::lan::NetConfig::loopback(0, "Cookie".into(), 8)
        };
        let lan = crate::lan::Lan::start_with(Arc::new(SyncData::empty()), config).unwrap();
        let conn = |uuid: u128| test_play_conn(&lan, 1, uuid, None);
        // The body after the packet's one-byte VarInt id.
        let response = play::Serverbound::CookieResponse(cfg::CookieResponse {
            key: "minecraft:test".into(),
            payload: None,
        })
        .encode();
        let expected = play::Clientbound::Disconnect(cfg::Disconnect {
            reason: translatable("multiplayer.disconnect.unexpected_query_response", &[]),
        })
        .encode();
        for uuid in [2, 1] {
            match conn(uuid).packet(COOKIE_RESPONSE, response[1..].to_vec()) {
                Verdict::Kick(text, body) => {
                    assert_eq!(text, "Unexpected custom data from client");
                    assert_eq!(body, expected);
                }
                _ => panic!("the cookie response of player {uuid} did not disconnect them"),
            }
        }
        // A packet the player may send still goes through.
        assert!(matches!(
            conn(2).packet(CLIENT_TICK_END, Vec::new()),
            Verdict::Go
        ));
    }
}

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
mod outgoing_budget_tests {
    use super::*;
    use horizon_protocol::connection::Framing;
    fn sender(framing: Framing) -> PlayerSender {
        let pending = Arc::default();
        let outbox =
            io_pool::Outbox::new(Arc::clone(&pending), !matches!(framing, Framing::Memory))
                .unwrap();
        PlayerSender {
            payload_transport: Transport::empty(),
            hidden_cauldron_kind: None,
            undrained: Arc::default(),
            pending,
            held: Arc::default(),
            staging: Arc::default(),
            late: Arc::default(),
            taken: Arc::default(),
            framing,
            to: To::Pool(
                outbox,
                Arc::new(KeepAliveWatch {
                    start: Instant::now(),
                    alive: Arc::new(AtomicI64::new(-1)),
                }),
            ),
            wire: None,
            datapack_offer: None,
            data_map_generation: Arc::default(),
            announced: Arc::default(),
            viewed_levels: Default::default(),
            menu_extra_rev: 0,
            chunk_holds: None,
            packet_counts: Arc::default(),
            connect: None,
            older_client: None,
            info: Arc::default(),
        }
    }
    #[test]
    fn a_plugin_message_framed_ahead_takes_the_older_clients_id() {
        use horizon_protocol::{State, ids};
        let mut s = sender(Framing::Memory);
        let play = vec![
            ids::play::clientbound::CUSTOM_PAYLOAD as u8,
            3,
            b'a',
            b':',
            b'b',
            7,
        ];
        let config = vec![
            ids::configuration::clientbound::CUSTOM_PAYLOAD as u8,
            3,
            b'a',
            b':',
            b'b',
        ];
        // A 26.3 client takes the body as it is.
        assert_eq!(
            s.body_for_client(State::Play, play.clone()),
            Some(play.clone())
        );
        // Nor is it renumbered for one a proxy in front translates for: the proxy does that.
        s.info = Arc::new(ConnectionInfo {
            behind_proxy: Some(horizon_protocol::adapter::ServerVersion::V1_21_4),
            ..Default::default()
        });
        assert_eq!(
            s.body_for_client(State::Play, play.clone()),
            Some(play.clone())
        );
        // 1.21.4: custom_payload is 25 in play, still 1 in configuration.
        s.older_client = Some(horizon_protocol::adapter::ServerVersion::V1_21_4);
        let down = s.body_for_client(State::Play, play.clone()).unwrap();
        assert_eq!((down[0], &down[1..]), (25, &play[1..]));
        assert_eq!(
            s.body_for_client(State::Configuration, config.clone()),
            Some(config)
        );
    }
    /// The client's own number, whether this connection translates for it or the proxy in front does.
    #[test]
    fn a_client_keeps_its_own_protocol_number() {
        use horizon_protocol::adapter::ServerVersion;
        let mut s = sender(Framing::Memory);
        assert_eq!(s.client_protocol(), 779, "26.4.1, the pinned release");
        s.older_client = Some(ServerVersion::V1_21_4);
        assert_eq!(s.client_protocol(), 769);
        s.older_client = None;
        s.info = Arc::new(ConnectionInfo {
            behind_proxy: Some(ServerVersion::V1_21_1),
            ..Default::default()
        });
        assert_eq!(s.client_protocol(), 767);
    }
    /// A mod's payload published while a watched packet waits for its ruling goes out behind the
    /// packets sent before it and ahead of the ones sent after it, never between them and the ruling.
    #[test]
    fn a_payload_published_while_staging_keeps_its_place_in_the_order() {
        let (sender, queued) = PlayerSender::payload_executor_test_sender(Transport::empty());
        let _watch = crate::lan::outgoing_watch::test_lock();
        crate::lan::outgoing_watch::watch(&[120], true);
        sender.send(vec![120, 1]);
        sender.send(vec![3]);
        crate::lan::outgoing_watch::watch(&[120], false);
        assert!(sender.staging());
        let id = PayloadId("test:raw".into());
        let payload = sender.prepare_payload(vec![77, 88], &id).unwrap();
        payload.publish().unwrap();
        // Nothing, the payload included, is queued before the ruling.
        assert!(queued().is_empty());
        let staged = sender.take_staged();
        assert_eq!(staged.len(), 2);
        sender.send(vec![4]);
        sender.release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
        let out = queued();
        assert_eq!(out.len(), 4);
        assert_eq!((&out[0], &out[1]), (&vec![120, 1], &vec![3]));
        assert_eq!(out[3], vec![4]);
        assert!(out[2].ends_with(&[77, 88]), "the payload is third: {out:?}");
        assert!(!sender.staging());
    }
    /// A payload published behind a held multi-packet run goes out behind the whole run, not
    /// inside it: publishing counts held bodies, taking the run unpacks it into packets, and
    /// the payload's place is remapped to packets as it is taken.
    #[test]
    fn a_payload_published_behind_a_held_run_stays_behind_the_whole_run() {
        let (sender, queued) = PlayerSender::payload_executor_test_sender(Transport::empty());
        let _watch = crate::lan::outgoing_watch::test_lock();
        crate::lan::outgoing_watch::watch(&[120], true);
        // The watched packet starts staging; the run behind it is held whole.
        sender.send(vec![120, 1]);
        crate::lan::outgoing_watch::watch(&[120], false);
        assert!(sender.staging());
        let mut buf = crate::lan::body::RunBuf::default();
        for packet in [vec![10, 1], vec![11, 2], vec![12, 3]] {
            buf.push(&packet);
        }
        let buf = Arc::new(buf);
        sender.send_many([crate::lan::body::Run::new(&buf, 0, 3).into_body()]);
        assert_eq!(
            sender.held_bodies().len(),
            2,
            "the watched packet and the whole run"
        );
        let id = PayloadId("test:raw".into());
        sender
            .prepare_payload(vec![77, 88], &id)
            .unwrap()
            .publish()
            .unwrap();
        assert!(queued().is_empty());
        let staged = sender.take_staged();
        assert_eq!(
            staged
                .iter()
                .map(|b| b.clone().into_vec())
                .collect::<Vec<_>>(),
            [vec![120, 1], vec![10, 1], vec![11, 2], vec![12, 3]],
            "the run is taken as its packets"
        );
        sender.release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
        let out = queued();
        assert_eq!(out.len(), 5, "{out:?}");
        assert_eq!(out[0], vec![120, 1]);
        assert_eq!(out[1], vec![10, 1]);
        assert_eq!(out[2], vec![11, 2]);
        assert_eq!(out[3], vec![12, 3]);
        assert!(
            out[4].ends_with(&[77, 88]),
            "the payload is behind the whole run: {out:?}"
        );
        assert!(!sender.staging());
    }
    /// A held run whose packets do not fit the budget when taken is dropped whole instead of
    /// handed out uncharged: a ruling cancelling one of its packets would otherwise refund
    /// a charge that was never taken and wrap `pending`.
    #[test]
    fn a_run_that_does_not_fit_when_taken_is_dropped_uncharged() {
        let s = sender(Framing::Network(None));
        let _hold = Holding::start();
        let mut buf = crate::lan::body::RunBuf::default();
        for i in 0..20u8 {
            buf.push(&[10 + i, i]);
        }
        let buf = Arc::new(buf);
        s.send_many([crate::lan::body::Run::new(&buf, 0, 20).into_body()]);
        let run_cost = io_pool::charge(s.held_bodies()[0].retained());
        s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
        let staged = s.take_staged();
        assert!(
            staged.is_empty(),
            "the unpacked packets were not handed out"
        );
        assert_eq!(
            s.pending.load(Ordering::Relaxed),
            io_pool::MAX_PENDING - run_cost,
            "only the run's own charge was handed back"
        );
        assert!(
            !outbox(&s).alive(),
            "the failed reservation closed the connection"
        );
    }
    #[test]
    fn empty_prepared_journal_records_are_bounded_and_fully_refunded() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let cost = io_pool::charge(0) + 512;
        let mut permits = Vec::new();
        for _ in 0..io_pool::MAX_PENDING / cost {
            permits.push(s.prepare_payload(Vec::new(), &id).unwrap());
        }
        assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
        assert!(s.pending.load(Ordering::Relaxed) <= io_pool::MAX_PENDING);
        assert!(matches!(
            s.prepare_payload(Vec::new(), &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(permits.pop());
        assert_eq!(s.pending.load(Ordering::Relaxed), permits.len() * cost);
        let replacement = s.prepare_payload(Vec::new(), &id).unwrap();
        drop(replacement);
        drop(permits);
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn prepared_reservations_refund_and_share_capacity() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
        let p = s.prepare_payload(body, &id).unwrap();
        assert!(s.pending.load(Ordering::Relaxed) > io_pool::MAX_PENDING - 4096);
        assert!(matches!(
            s.prepare_payload(vec![0; 8192], &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(p);
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
        let p = s.prepare_payload(vec![0; 9 << 20], &id).unwrap();
        s.close();
        assert!(matches!(p.publish(), Err(PayloadSendError::Disconnected)));
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn prepare_does_not_deliver_and_publish_reuses_compressed_contents() {
        let s = sender(Framing::Network(Some(32)));
        let id = PayloadId("test:raw".into());
        let body = vec![42; 10000];
        let expected = Framing::Network(Some(32)).contents(&body).unwrap();
        let p = s.prepare_payload(body, &id).unwrap();
        let To::Pool(outbox, _) = &s.to else {
            unreachable!()
        };
        assert!(outbox.queued_contents().is_empty());
        assert_eq!(p.bytes.as_ref().unwrap(), &expected);
        p.publish().unwrap();
        assert_eq!(outbox.queued_contents(), [expected]);
        let before = s.pending.load(Ordering::Relaxed);
        let hold = Holding::start();
        s.send(Vec::with_capacity(20000));
        assert_eq!(
            s.pending.load(Ordering::Relaxed),
            before + io_pool::charge(20000)
        );
        drop(hold);
        s.flush();
        let reserved = s.prepare_payload(vec![1; 400], &id).unwrap();
        assert!(s.pending.load(Ordering::Relaxed) > before + 20000);
        drop(reserved);
    }
    #[test]
    fn network_refuses_before_queueing_and_empty_messages_cost_space() {
        let s = sender(Framing::Network(None));
        assert!(matches!(
            s.prepare_payload(vec![0; 1 << 21], &PayloadId("test:raw".into())),
            Err(PayloadSendError::FrameTooLarge { .. })
        ));
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
        let _hold = Holding::start();
        for _ in 0..(io_pool::MAX_PENDING / io_pool::charge(0) + 10) {
            s.send(Vec::new());
        }
        assert!(s.pending.load(Ordering::Relaxed) <= io_pool::MAX_PENDING);
        assert!(s.held().len() < io_pool::MAX_PENDING / std::mem::size_of::<Vec<u8>>());
    }
    fn outbox(s: &PlayerSender) -> &Arc<io_pool::Outbox> {
        let To::Pool(outbox, _) = &s.to else {
            unreachable!()
        };
        outbox
    }
    // A first view may exceed the network limit just as a mod syncs its attachments (#28432).
    #[test]
    fn a_memory_first_view_leaves_room_for_prepared_payloads_and_bundles() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        s.send(Vec::with_capacity(io_pool::MAX_PENDING));
        let backlog = s.pending.load(Ordering::Relaxed);
        assert!(backlog > io_pool::MAX_PENDING);

        s.prepare_payload(vec![1], &id).unwrap().publish().unwrap();
        s.prepare_bundle(vec![(vec![2], id)])
            .unwrap()
            .publish()
            .unwrap();
        assert!(outbox(&s).alive());
        assert_eq!(outbox(&s).queued(), 5); // first view, payload and delimited bundle
        assert!(s.pending.load(Ordering::Relaxed) > backlog);
    }
    #[test]
    fn dropping_an_unpublished_memory_bundle_restores_payload_capacity() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let prepare = || {
            let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
            s.prepare_bundle(vec![(body, id.clone())]).unwrap()
        };
        let first = prepare();
        assert!(matches!(
            s.prepare_payload(vec![0; 8192], &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(first);
        // A leaked payload reservation would reject the next bundle even if the total is zero.
        drop(prepare());
        assert_eq!(s.queued(), (0, 0));
    }
    #[test]
    fn a_queued_memory_bundle_holds_payload_capacity_until_drained() {
        let s = sender(Framing::Memory);
        let id = PayloadId("test:raw".into());
        let body = Vec::with_capacity(io_pool::MAX_PENDING - 4096);
        s.prepare_bundle(vec![(body, id.clone())])
            .unwrap()
            .publish()
            .unwrap();
        assert!(matches!(
            s.prepare_payload(vec![0; 8192], &id),
            Err(PayloadSendError::Backpressure)
        ));
        drop(outbox(&s).take(true));
        assert_eq!(s.pending.load(Ordering::Relaxed), 0);
        s.prepare_payload(vec![0; 8192], &id).unwrap();
    }
    #[test]
    fn network_payloads_and_bundles_share_the_ordinary_packet_limit() {
        let s = sender(Framing::Network(None));
        let id = PayloadId("test:raw".into());
        s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
        assert!(matches!(
            s.prepare_payload(vec![1], &id),
            Err(PayloadSendError::Backpressure)
        ));
        assert!(matches!(
            s.prepare_bundle(vec![(vec![2], id)]),
            Err(PayloadSendError::Backpressure)
        ));
        assert_eq!(s.pending.load(Ordering::Relaxed), io_pool::MAX_PENDING);
    }
    // The integrated server's own player: a reopened world sends its whole first view at once,
    // more than the network budget, and the player must stay (#12849, #18313).
    #[test]
    fn a_memory_connection_stays_open_past_the_budget_on_send() {
        let s = sender(Framing::Memory);
        s.send(Vec::with_capacity(io_pool::MAX_PENDING));
        s.send(vec![1, 2, 3]);
        assert!(outbox(&s).alive(), "send closed the connection");
        assert_eq!(outbox(&s).queued(), 2);
    }
    #[test]
    fn a_memory_connection_stays_open_past_the_budget_on_send_many() {
        let s = sender(Framing::Memory);
        let half = io_pool::MAX_PENDING / 2;
        s.send_many([Vec::with_capacity(half), Vec::with_capacity(half)]);
        assert!(outbox(&s).alive(), "send_many closed the connection");
        {
            let _hold = Holding::start();
            s.send_many([Vec::with_capacity(half), vec![1, 2, 3]]);
        }
        s.flush();
        assert!(outbox(&s).alive(), "a held send_many closed the connection");
        assert_eq!(outbox(&s).queued(), 4);
    }
    #[test]
    fn a_memory_connection_past_the_budget_still_gets_its_disconnect() {
        let s = sender(Framing::Memory);
        // A first view's burst already queued.
        s.pending.store(io_pool::MAX_PENDING, Ordering::Relaxed);
        let reason = translatable("disconnect.closed", &[]);
        s.disconnect(reason.clone());
        let expected = play::Clientbound::Disconnect(cfg::Disconnect { reason }).encode();
        assert_eq!(
            outbox(&s).queued_contents().last(),
            Some(&expected),
            "the disconnect was dropped"
        );
    }
    /// A network client that reads slowly keeps the budget: past it, it is closed.
    #[test]
    fn a_network_connection_still_closes_past_the_budget() {
        let s = sender(Framing::Network(None));
        s.send(Vec::with_capacity(io_pool::MAX_PENDING));
        assert!(!outbox(&s).alive());
        assert_eq!(outbox(&s).queued(), 0);
    }
    /// A held `send_many` holds the same bodies (a shared one still the one shared copy), in the same order and at
    /// the same charge, with the sum reserved at once.
    #[test]
    fn a_held_send_many_holds_the_same_bodies_at_the_same_charge_in_bulk() {
        let shared = Body::shared(vec![7, 1, 2]);
        let s = sender(Framing::Network(None));
        let _hold = Holding::start();
        s.send_many([
            Body::from(vec![1u8, 2]),
            shared.clone(),
            Body::from(Vec::<u8>::with_capacity(64)),
        ]);
        s.send_many([shared.clone()]);
        s.send_many(Vec::<Body>::new());
        let held = s.held_bodies();
        assert_eq!(held.len(), 4);
        assert_eq!(
            s.pending.load(Ordering::Relaxed),
            io_pool::charge(2) + io_pool::charge(3) + io_pool::charge(64) + io_pool::charge(3)
        );
        assert!(outbox(&s).alive());
        let (Body::Shared(original), Body::Shared(kept)) = (&shared, &held[3]) else {
            panic!("the shared body stays shared");
        };
        assert!(Arc::ptr_eq(original, kept), "the one shared copy");
    }
    /// Past the budget a held `send_many` closes the connection at the same body as body by body: the bodies
    /// before it stay held and charged, the rest are dropped.
    #[test]
    fn a_held_send_many_past_the_budget_closes_at_the_same_body_in_bulk() {
        let s = sender(Framing::Network(None));
        // Room for two of the bodies below, not three.
        s.pending.store(
            io_pool::MAX_PENDING - 2 * io_pool::charge(100) - 1,
            Ordering::Relaxed,
        );
        let _hold = Holding::start();
        s.send_many((0..5u8).map(|i| {
            let mut body = Vec::with_capacity(100);
            body.push(i);
            body
        }));
        assert_eq!(s.held_bodies(), [vec![0u8], vec![1]]);
        assert_eq!(s.pending.load(Ordering::Relaxed), io_pool::MAX_PENDING - 1);
        assert!(!outbox(&s).alive(), "past the budget the connection closes");
    }

    /// A held `send_many` with a body of a watched id starts staging, as one body at a time does; one
    /// without does not.
    #[test]
    fn a_held_send_many_of_a_watched_id_stages_in_bulk() {
        let _watch = crate::lan::outgoing_watch::test_lock();
        let run = |bodies: &[Vec<u8>]| {
            let s = sender(Framing::Network(None));
            let _hold = Holding::start();
            s.send_many(bodies.iter().cloned());
            (s.staging(), s.held_bodies())
        };
        let watched = [vec![1u8], vec![119, 5], vec![3]];
        let plain = [vec![1u8], vec![118, 5], vec![3]];
        crate::lan::outgoing_watch::watch_for("send-many-test", &[119], true);
        let (staged, held) = run(&watched);
        let (unstaged, _) = run(&plain);
        crate::lan::outgoing_watch::watch_for("send-many-test", &[119], false);
        assert!(staged, "a watched body stages");
        assert!(!unstaged, "nothing watched, nothing staged");
        assert_eq!(held, watched);
    }
}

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
mod handshake_hook_tests {
    use super::*;
    use io_pool::Verdict;

    fn lan() -> crate::lan::Lan {
        let config = crate::lan::NetConfig {
            announce: false,
            listen: false,
            ..crate::lan::NetConfig::loopback(0, "Handshake".into(), 8)
        };
        crate::lan::Lan::start_with(Arc::new(crate::lan::data::SyncData::empty()), config).unwrap()
    }

    fn send_handshake(c: &mut Connection, host: &str, intent: i32) {
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: host.into(),
                port: 25570,
                intent,
            })
            .encode(),
        )
        .unwrap();
    }

    /// A mod that refuses the handshake gets its reason to the client as a login disconnect,
    /// before any login packet; the question carries what the client sent, once.
    #[test]
    fn a_refused_handshake_disconnects_before_the_login() {
        let lan = lan();
        lan.shared.handshake.set_listened(true);
        let mut c = Connection::local(lan.connect_local().unwrap());
        send_handshake(&mut c, "play.example\0data", handshake::LOGIN);
        let ask = loop {
            if let Some(ask) = lan.shared.handshake.take().pop() {
                break ask;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            (ask.host.as_str(), ask.port, ask.address),
            ("play.example\0data", 25570, None)
        );
        assert_eq!(ask.protocol, horizon_protocol::PROTOCOL_VERSION);
        let reason = crate::text::Text::literal("Bedrock key rejected").component();
        ask.answer(crate::lan::handshake_gate::Answer {
            host: "play.example".into(),
            refusal: Some(crate::lan::data::component_nbt(&reason)),
        });
        let (id, payload) = c.recv().unwrap();
        match login::Clientbound::decode(id, &payload).unwrap() {
            login::Clientbound::Disconnect(d) => {
                assert_eq!(d.reason_json, "\"Bedrock key rejected\"")
            }
            other => panic!("expected a disconnect, got {other:?}"),
        }
        assert!(lan.shared.handshake.take().is_empty(), "asked once");
    }

    /// A status ping is not a login: the mods are not asked.
    #[test]
    fn a_status_ping_is_not_asked() {
        let lan = lan();
        lan.shared.handshake.set_listened(true);
        let mut c = Connection::local(lan.connect_local().unwrap());
        send_handshake(&mut c, "play.example", handshake::STATUS);
        c.send(&status::Serverbound::StatusRequest(Empty).encode())
            .unwrap();
        let (id, payload) = c.recv().unwrap();
        assert!(matches!(
            status::Clientbound::decode(id, &payload).unwrap(),
            status::Clientbound::StatusResponse(_)
        ));
        assert!(lan.shared.handshake.take().is_empty());
    }
    #[test]
    fn play_conn_defers_packet_on_ingress_pressure_and_flushes_when_drained() {
        use io_pool::Session;
        let lan = lan();
        // Saturate the 96 MiB ingress budget so the next packet hits `Refusal::Pressure`.
        let filler = NetEvent::Left(99, String::with_capacity((96 << 20) - 4096));
        lan.shared.events.send(filler).unwrap();

        let mut c = test_play_conn(&lan, 7, 7, None);
        let encoded = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            id: 42,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
        })
        .encode();
        let (id, payload) = (i32::from(encoded[0]), encoded[1..].to_vec());

        assert!(matches!(c.packet(id, payload), Verdict::Defer));
        assert!(c.deferred.is_some());
        assert!(matches!(c.flush_deferred(), Verdict::Defer));

        // Drain the ingress channel so budget is available again.
        let _ = lan.poll();
        assert!(matches!(c.flush_deferred(), Verdict::Go));
        assert!(c.deferred.is_none());
        let events = lan.poll();
        assert!(events.into_iter().any(|r| matches!(
            r.into_parts().0,
            NetEvent::Packet(7, p, _) if matches!(
                p.as_ref(),
                play::Serverbound::AcceptTeleportation(play::AcceptTeleportation { id: 42, .. })
            )
        )));
    }

    /// A decoded packet charged past the whole ingress budget can never be queued: it closes the
    /// connection instead of being held (with its memory) until the keep-alive timeout.
    #[test]
    fn play_conn_closes_on_an_event_larger_than_the_ingress_budget() {
        let lan = lan();
        let mut c = test_play_conn(&lan, 9, 9, None);
        let undrained = c.undrained.clone();
        // Reserved, never written: the charge is the capacity, not touched pages.
        let huge = play::Serverbound::Unknown(999, Vec::with_capacity(96 << 20));
        assert!(undrained.handed(5));
        let event = NetEvent::Packet(9, Box::new(huge), 5);
        assert!(!lan.shared.events.fits(&event));
        let refused = lan.shared.events.send(event).unwrap_err();
        assert_eq!(refused.reason, crate::net::ingress::Refusal::Pressure);
        assert!(matches!(c.refused(refused), Verdict::Close(_)));
        assert!(c.deferred.is_none());
        assert_eq!(undrained.packets.load(Ordering::Acquire), 0);
        assert_eq!(undrained.bytes.load(Ordering::Acquire), 0);
    }

    #[test]
    fn play_conn_left_sends_over_budget_and_releases_deferred_undrained_bytes() {
        use io_pool::Session;
        let lan = lan();
        let filler = NetEvent::Left(99, String::with_capacity((96 << 20) - 4096));
        lan.shared.events.send(filler).unwrap();

        let mut c = test_play_conn(&lan, 8, 8, None);
        let undrained = c.undrained.clone();
        let encoded = play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            id: 1,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
        })
        .encode();
        let (id, payload) = (i32::from(encoded[0]), encoded[1..].to_vec());
        let payload_len = payload.len();

        assert!(matches!(c.packet(id, payload), Verdict::Defer));
        assert!(undrained.bytes.load(Ordering::Relaxed) >= payload_len);

        // Even while the channel is at budget, `left` must release undrained bytes and deliver `NetEvent::Left`.
        c.left("Disconnected".to_owned());
        assert_eq!(undrained.bytes.load(Ordering::Relaxed), 0);
        let events = lan.poll();
        assert!(events.into_iter().any(|r| matches!(
            r.into_parts().0,
            NetEvent::Left(8, reason) if reason == "Disconnected"
        )));
    }
}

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
