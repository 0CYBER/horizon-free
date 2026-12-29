//! Hosting a world on the local network. The network side lives here: the
//! listener, the per-connection handshake/login/configuration threads
//! (`conn`), the network threads every player in the play state is served on
//! (`io_pool`), plus the data the configuration phase sends (`data`). The play
//! state is driven by the game thread (`hub`), which only ever exchanges
//! decoded packets with these threads, so a world that is not open to the
//! network pays nothing.
pub mod abilities;
mod advancements;
pub mod announced_channels;
pub mod config_payloads;
pub use advancements::ServerAdvancements;
pub mod anticheat;
pub mod arrivals;
pub mod attributes;
mod biome_resend;
mod body;
pub mod border;
pub mod box_memo;
pub mod brake;
pub mod carried_sync;
pub mod chunk_cache;
pub mod chunk_ref;
pub mod chunk_watch;
pub mod chunks;
pub mod clientbound_rewriter;
pub mod code_of_conduct;
mod command_order;
pub mod command_suggestions;
pub mod commands;
pub mod conn;
pub mod containers;
pub mod data;
pub mod discovery;
mod effect_meta;
pub mod entity;
pub mod equipment_cache;
pub mod far;
mod flood;
pub mod forwarding;
#[cfg(test)]
pub(crate) mod fuzz_rng;
pub mod geysers;
pub mod guest;
pub mod guest_list;
pub mod handoff;
pub mod handshake_gate;
pub mod hub;
pub mod import;
mod io_pool;
pub mod lids;
pub mod menu;
pub mod menu_extra_rev;
pub mod outgoing_watch;
pub mod packet_counts;
#[cfg(test)]
mod payload_bounds_tests;
pub mod ping_ledger;
pub mod player_shown;
pub mod playerdata;
pub mod prediction;
pub mod provenance;
mod pullback;
pub mod recipe_snapshot;
pub mod recipes;
pub mod recorder;
mod recording;
mod registry_names;
mod restart;
pub mod scoreboard;
mod solids;
mod sound_order;
mod terrain_view;
pub mod tracking;
pub mod viewed_levels;
pub mod virtual_op;
pub mod waypoints;

pub use body::{Body, OneOrMany};
pub use conn::{Holding, PlayerSender, Ruling, flush_all};
use horizon_protocol::packets::play;
use horizon_protocol::{
    GAME_VERSION, PROTOCOL_VERSION, crypto::uuid_string, packets::configuration::ClientInformation,
    text::translatable,
};
pub use io_pool::wait_for_disconnects;
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering},
        mpsc::{Receiver, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// IntegratedServer.MAX_PLAYERS.
pub const MAX_PLAYERS: usize = 8;

/// Messages from the connection threads to the game thread.
pub enum NetEvent {
    /// Frozen receiver identity and credit, retained through its main root transaction.
    RawPayload(Box<crate::raw_payloads::Delivery>),
    /// A client finished configuration and enters the play state.
    Joined(Box<Joined>),
    /// A packet and the bytes of its body on the wire.
    Packet(u32, Box<play::Serverbound>, usize),
    /// The connection ended (reason for the log).
    Left(u32, String),
    /// A connection-local kick of this player, with its reason: the game
    /// thread publishes it as the `player_kicked` hook (`HostEvent::Kicked`),
    /// as a hub kick does, before the `Left` that ends the connection.
    Kicked {
        conn: u32,
        player: u128,
        name: String,
        reason: String,
    },
    /// PlayerList.disconnectAllPlayersWithProfile: a new login of this
    /// profile replaces the player already in the world.
    Duplicate(u128),
}
pub struct Joined {
    pub conn: u32,
    pub uuid: u128,
    pub name: String,
    /// The profile's properties (skin textures, in online mode).
    pub properties: Vec<horizon_protocol::packets::login::Property>,
    pub info: ClientInformation,
    pub brand: String,
    pub sender: PlayerSender,
    /// Smoothed keep-alive round trip in milliseconds.
    pub latency: Arc<AtomicI32>,
    pub address: SocketAddr,
    /// The login used up an expectation of a proxy's (`player-expect`) when it
    /// started (`arrivals`).
    pub expected: bool,
}
pub(crate) fn event_channel() -> (
    crate::net::ingress::Producer<NetEvent>,
    crate::net::ingress::Consumer<NetEvent>,
) {
    crate::net::ingress::channel(
        horizon_protocol::buf::MAX_PACKET_HEAP,
        NetEvent::ingress_charge,
    )
    .expect("positive incoming byte budget")
}
#[cfg(test)]
pub(crate) fn event_channel_with_capacity(
    capacity: usize,
) -> (
    crate::net::ingress::Producer<NetEvent>,
    crate::net::ingress::Consumer<NetEvent>,
) {
    crate::net::ingress::channel(capacity, NetEvent::ingress_charge)
        .expect("positive test incoming byte budget")
}
impl NetEvent {
    fn ingress_charge(&self) -> usize {
        use horizon_protocol::retained::OwnedHeap;
        use std::mem::size_of;
        let owned = match self {
            Self::RawPayload(delivery) => size_of::<crate::raw_payloads::Delivery>()
                .saturating_add(delivery.incoming.owned_heap_bytes()),
            Self::Joined(joined) => {
                let Joined {
                    conn: _,
                    uuid: _,
                    name,
                    properties,
                    info,
                    brand,
                    sender: _,
                    latency: _,
                    address: _,
                    expected: _,
                } = joined.as_ref();
                // sender/latency are shared physical provider state, not this record.
                size_of::<Joined>()
                    .saturating_add(name.capacity())
                    .saturating_add(properties.owned_heap_bytes())
                    .saturating_add(info.owned_heap_bytes())
                    .saturating_add(brand.capacity())
            }
            Self::Packet(_, packet, _) => {
                size_of::<play::Serverbound>().saturating_add(packet.as_ref().owned_heap_bytes())
            }
            Self::Left(_, reason) => reason.capacity(),
            Self::Kicked { name, reason, .. } => name.capacity() + reason.capacity(),
            Self::Duplicate(_) => 0,
        };
        // Source snapshot, guest inbox, derived HostEvent batch and credit marker,
        // with spare-capacity allowance. No wire-length proxy for owned buffers.
        owned.saturating_add(
            8 * size_of::<(
                Self,
                play::Serverbound,
                hub::HostEvent,
                crate::net::ingress::ReceiveLease<Self>,
                usize,
                usize,
            )>(),
        )
    }
}
/// What a [`PlayerSender`] made for a test's channel gives it.
pub enum Out {
    /// A packet body: VarInt id and payload.
    Packet(Vec<u8>),
    /// Packet bodies held during a tick, in order.
    Packets(Vec<Vec<u8>>),
    /// Send a play disconnect with this component, then close.
    Disconnect(horizon_core::nbt::Tag),
}

/// PlayerList.canPlayerLogin for a dedicated server: the disconnect reason
/// (bans, whitelist) for a profile connecting from an address, if refused.
pub type LoginGate =
    Arc<dyn Fn(SocketAddr, u128, &str) -> Option<horizon_core::nbt::Tag> + Send + Sync>;

/// online-mode=true: the X25519 key pair the server made at startup
/// (MinecraftServer.initializeKeyPair) and how players are verified.
pub struct OnlineMode {
    pub key: horizon_protocol::crypto::KeyExchange,
    /// The public key as X.509 (PublicKey.getEncoded), sent in the key packet.
    pub public_der: Vec<u8>,
    /// prevent-proxy-connections: the session service also checks the address.
    pub prevent_proxy: bool,
    /// The RSA key pair (and its X.509 encoding) older clients (accept-older-clients) still log in with,
    /// made when the first of them does.
    legacy: std::sync::OnceLock<Option<(horizon_protocol::rsa::RsaPrivateKey, Vec<u8>)>>,
}

impl OnlineMode {
    /// MinecraftServer.initializeKeyPair.
    pub fn generate(prevent_proxy: bool) -> Result<Self, String> {
        let key = horizon_protocol::crypto::KeyExchange::generate()
            .map_err(|e| format!("Failed to generate key pair: {e}"))?;
        Ok(Self {
            public_der: key.public_key_der().to_vec(),
            key,
            prevent_proxy,
            legacy: std::sync::OnceLock::new(),
        })
    }
    /// The RSA key pair a client before 26.4 is sent (MinecraftServer.initializeKeyPair as it was).
    pub fn legacy_key(&self) -> Option<&(horizon_protocol::rsa::RsaPrivateKey, Vec<u8>)> {
        self.legacy
            .get_or_init(|| {
                let key = horizon_protocol::rsa::RsaPrivateKey::generate(1024).ok()?;
                let der = key.public_der();
                Some((key, der))
            })
            .as_ref()
    }
    /// IntegratedServer.initServer (`setUsesAuthentication(true)`): a LAN or
    /// friends world authenticates its guests when the host is signed in;
    /// an offline name hosts in offline mode.
    pub fn lan() -> Option<Arc<Self>> {
        crate::auth::current()?;
        Self::generate(false)
            .map_err(|e| log::warn!("LAN stays in offline mode: {e}"))
            .ok()
            .map(Arc::new)
    }
}

/// The dedicated server's log for the login phase: (thread, level, line)
/// written as vanilla's Log4j would, and the language that turns a
/// disconnect reason into its text (Component.getString).
#[derive(Clone)]
pub struct NetLog {
    pub write: Arc<dyn Fn(&str, &str, &str) + Send + Sync>,
    pub lang: Arc<horizon_protocol::text::Language>,
    /// log-ips: addresses in the log, or "<ip address withheld>".
    pub log_ips: bool,
}

/// The server.properties key that lets only the Horizon client join (off unless "true").
pub const HORIZON_CLIENTS_ONLY: &str = "horizon-clients-only";
/// What another client is told.
pub const HORIZON_CLIENTS_ONLY_REASON: &str =
    "This server is for the Horizon client: playhorizon.dev";
/// The server.properties key (server.toml's `server.accept_older_clients`) that lets clients of 1.20.5 to
/// 26.2 join and play (off unless "true").
pub const ACCEPT_OLDER_CLIENTS: &str = "horizon-accept-older-clients";
/// What a 26.2 client is told while only its packet ids are translated (#10404).
pub const OLDER_CLIENTS_UNFINISHED: &str =
    "This server lets 26.2 join, but Horizon cannot translate 26.2 yet: join with 26.4.1";

/// How the server side of the network behaves: an integrated server's LAN
/// uses the defaults, a dedicated server takes them from server.properties.
#[derive(Clone)]
pub struct NetConfig {
    /// server-ip (all interfaces when absent).
    pub bind: Option<std::net::IpAddr>,
    /// 0 picks a free port.
    pub port: u16,
    pub motd: String,
    pub max_players: usize,
    /// network-compression-threshold; negative disables compression.
    pub compression_threshold: i32,
    /// rate-limit: packets a second a player may average before being kicked
    /// (RateKickingConnection); 0 is off.
    pub rate_limit: i32,
    /// enable-status: answer status pings.
    pub enable_status: bool,
    /// allowed-connection-ids (empty: no gate): when non-empty, status and login handshakes
    /// must carry a matching `_id` query in their host.
    pub allowed_connection_ids: Vec<String>,
    /// status-contact-details (empty: omitted): sent in the status response JSON
    /// under `contact`, so server listings can show how to reach the owners.
    pub status_contact_details: String,
    /// enable-legacy-status: answer pre-1.7 (`0xFE`) legacy status pings, on top
    /// of `enable_status` (vanilla's default is on).
    pub enable_legacy_status: bool,
    pub hide_online_players: bool,
    /// server-icon.png (64x64 PNG bytes).
    pub favicon: Option<Vec<u8>>,
    /// Secure chat: a dedicated server's, or a signed-in host's integrated server (not enforced).
    pub secure_chat: Option<Arc<SecureChat>>,
    pub accepts_transfers: bool,
    /// LanServerPinger: announce the world on the local network.
    pub announce: bool,
    /// Accept connections from the network. Without it only local ones
    /// (`Lan::connect_local`): an integrated server not open to the LAN.
    pub listen: bool,
    /// Ops bypass a full server (ServerOpList.canBypassPlayerLimit).
    pub bypasses_limit: Option<Arc<dyn Fn(u128) -> bool + Send + Sync>>,
    pub gate: Option<LoginGate>,
    /// Online mode: players are authenticated (a LAN world's when its host is signed in).
    pub online: Option<Arc<OnlineMode>>,
    /// Behind a Velocity proxy: the secret its forwarded player information is signed with. Only an offline
    /// server (the proxy authenticates) uses it; without it a login is the plain offline one.
    pub forwarding_secret: Option<Vec<u8>>,
    /// `[transfer]` on: the players a proxy said would arrive
    /// (`arrivals::Transfers`), shared with the hub. A login uses its
    /// expectation up as it starts, once the bans and the whitelist let it in.
    pub arrivals: Option<Arc<std::sync::Mutex<arrivals::Expectations>>>,
    pub log: Option<NetLog>,
    /// server.properties `resource-pack`: offered to every player during
    /// configuration (a dedicated server's; MinecraftServer.getServerResourcePack).
    pub resource_pack: Option<crate::server::properties::ResourcePackInfo>,
    /// `enable-code-of-conduct`: the `codeofconduct/<language>.txt` texts
    /// (`MinecraftServer.getCodeOfConducts`), offered before the resource
    /// pack. Empty: no code of conduct.
    pub code_of_conducts: Vec<(String, String)>,
    /// MinecraftServer.serverLinks (a dedicated server's `bug-report-link`):
    /// sent in configuration when non-empty
    /// (ServerConfigurationPacketListenerImpl.startConfiguration).
    pub server_links: Vec<horizon_protocol::packets::configuration::ServerLink>,
    /// An integrated server's owner profile: the properties the window's own
    /// (memory) connection logs in with.
    pub owner_profile: Option<Arc<OwnerProfile>>,
    /// `IntegratedServer.getSingleplayerProfile` (`Minecraft.getGameProfile`): the
    /// integrated server's own player's name and UUID. A memory login whose name matches
    /// is that profile (the account's UUID); every other login derives the offline one.
    pub singleplayer_profile: Option<(String, u128)>,
    /// `horizon-clients-only` (Horizon's own server.properties key, off): a
    /// client whose `minecraft:brand` isn't Horizon's is turned away during
    /// configuration. A brand can be spoofed: a gate, not security.
    pub horizon_clients_only: bool,
    /// `horizon-accept-older-clients` (off): a client of 1.20.5 to 26.3 joins too, its packets translated
    /// (horizon_protocol::adapter::ClientSession). Off, it is turned away as vanilla turns it away.
    pub accept_older_clients: bool,
    /// Lets an older client past configuration into play. A dedicated server sets it with
    /// `accept_older_clients` (every release from 1.20.5 to 26.3 is translated); a LAN host leaves it off.
    /// False, such a client is told [`OLDER_CLIENTS_UNFINISHED`] before any registry data, tag or play
    /// packet would reach it.
    pub older_clients_play: bool,
    /// `horizon-lod-distance` (Horizon's own server.properties key, 64): how
    /// far, in chunks, the server samples far terrain for Horizon clients
    /// (`lod_net`); 0 serves none.
    pub lod_distance: u32,
    /// The shapes of the world's levels: their dimension types go to
    /// clients when the world's data packs changed them.
    pub levels: crate::chunk::LevelShapes,
}
impl NetConfig {
    /// A real TCP server confined to this machine, without multicast announcements.
    /// Use this for socket tests; `lan` retains the public LAN behaviour.
    pub fn loopback(port: u16, motd: String, max_players: usize) -> Self {
        Self {
            bind: Some(std::net::Ipv4Addr::LOCALHOST.into()),
            announce: false,
            ..Self::lan(port, motd, max_players)
        }
    }
    /// MinecraftServer.enforceSecureProfile.
    pub fn enforces_secure_chat(&self) -> bool {
        self.secure_chat.as_ref().is_some_and(|s| s.enforced())
    }
    /// IntegratedServer.publishServer.
    pub fn lan(port: u16, motd: String, max_players: usize) -> Self {
        Self {
            bind: None,
            port,
            motd,
            max_players,
            compression_threshold: 256,
            rate_limit: 0,
            enable_status: true,
            allowed_connection_ids: Vec::new(),
            status_contact_details: String::new(),
            enable_legacy_status: true,
            hide_online_players: false,
            favicon: None,
            secure_chat: None,
            accepts_transfers: false,
            announce: true,
            listen: true,
            bypasses_limit: None,
            gate: None,
            online: None,
            forwarding_secret: None,
            arrivals: None,
            log: None,
            resource_pack: None,
            code_of_conducts: Vec::new(),
            server_links: Vec::new(),
            horizon_clients_only: false,
            accept_older_clients: false,
            older_clients_play: false,
            lod_distance: crate::lod_net::DEFAULT_DISTANCE,
            levels: crate::chunk::LevelShapes::VANILLA,
            owner_profile: None,
            singleplayer_profile: None,
        }
    }
}

/// `IntegratedServer.getSingleplayerProfile` (`Minecraft.getGameProfile`):
/// the signed-in account's profile properties, its signed `textures` among
/// them, which the player list gives the owner so that LAN guests see the
/// owner's skin. Fetched in the background from the world's start; nothing
/// waits for it: until it answers (or when it fails) the owner is listed
/// without properties, as before.
pub struct OwnerProfile {
    properties: std::sync::OnceLock<Vec<horizon_protocol::packets::login::Property>>,
    fetch: Mutex<Receiver<Vec<horizon_protocol::packets::login::Property>>>,
}

impl OwnerProfile {
    pub fn new(
        fetch: impl FnOnce() -> Vec<horizon_protocol::packets::login::Property> + Send + 'static,
    ) -> Self {
        let (send, receive) = channel();
        let _ = std::thread::Builder::new()
            .name("Profile fetcher".into())
            .spawn(move || {
                let _ = send.send(fetch());
            });
        Self {
            properties: std::sync::OnceLock::new(),
            fetch: Mutex::new(receive),
        }
    }
    /// The owner's properties once fetched; empty while the fetch is out
    /// or when it failed. Never blocks.
    pub fn properties(&self) -> &[horizon_protocol::packets::login::Property] {
        if let Some(properties) = self.properties.get() {
            return properties;
        }
        let received = self.fetch.lock().ok().and_then(|r| match r.try_recv() {
            Ok(properties) => Some(properties),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Vec::new()),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        });
        match received {
            Some(properties) => self.properties.get_or_init(|| properties),
            None => &[],
        }
    }
}

/// A server's secure chat (DedicatedServer.enforceSecureProfile,
/// Services.profileKeySignatureValidator): the services' profile-key keys,
/// fetched in the background from startup and waited for by their first
/// use, as authlib's RetryableFetch does.
pub struct SecureChat {
    /// enforce-secure-profile, in online mode.
    pub enforce: bool,
    keys: std::sync::OnceLock<Vec<horizon_protocol::rsa::RsaPublicKey>>,
    fetch: Mutex<Option<JoinHandle<Vec<horizon_protocol::rsa::RsaPublicKey>>>>,
}

impl SecureChat {
    pub fn new(
        enforce: bool,
        fetch: impl FnOnce() -> Vec<horizon_protocol::rsa::RsaPublicKey> + Send + 'static,
    ) -> Self {
        let handle = std::thread::Builder::new()
            .name("Services keys".into())
            .spawn(fetch)
            .ok();
        Self {
            enforce,
            keys: std::sync::OnceLock::new(),
            fetch: Mutex::new(handle),
        }
    }
    /// The keys players' chat keys must be signed by (none when the
    /// services couldn't be reached).
    pub fn keys(&self) -> &[horizon_protocol::rsa::RsaPublicKey] {
        self.keys.get_or_init(|| {
            let handle = self.fetch.lock().ok().and_then(|mut h| h.take());
            handle.and_then(|h| h.join().ok()).unwrap_or_default()
        })
    }
    /// enforceSecureProfile: enforced, and able to check keys.
    pub fn enforced(&self) -> bool {
        self.enforce && !self.keys().is_empty()
    }
}

/// State shared with the connection threads.
pub struct Shared {
    payload_local: Arc<crate::raw_payloads::Local>,
    /// What the next login is sent; `PlayerList.reloadResources` swaps it.
    sync: Mutex<Arc<data::SyncData>>,
    pub events: crate::net::ingress::Producer<NetEvent>,
    pub config: NetConfig,
    /// Far terrain (`lod_net`): what a Horizon player's connection asks, when the server
    /// serves it.
    pub far: Option<crate::lod_net::Front>,
    motd: Mutex<String>,
    /// The hashes of the chunks sent, for clients that keep them (`chunk_ref`).
    pub chunk_refs: chunk_ref::Server,
    max_players: AtomicUsize,
    hide_online_players: AtomicBool,
    enable_status: AtomicBool,
    /// `DedicatedServer.setAcceptsTransfers`: whether a login by transfer from another server
    /// is accepted (`accepts-transfers`), live.
    accepts_transfers: AtomicBool,
    /// PlayerList.players in join order: profile id, name, and `ServerPlayer.allowsListing`
    /// (the client's "Allow Server Listings", true until its client information says otherwise).
    online: Mutex<Vec<(u128, String, bool)>>,
    /// Every placed player's tab list entry and way to reach them, whichever hub holds them (the server's or a
    /// resident region's), so a join, a leave or a change reaches the lists of the players in other hubs too.
    roster: Mutex<Vec<RosterEntry>>,
    /// Changes when a player enters or leaves the roster, or an entry in it changes ([`Self::roster_update`]).
    roster_revision: AtomicU64,
    restart: Mutex<restart::Restart>,
    /// The names and hides native mods set, for every hub ([`SharedNames`]), and its revision.
    names: Mutex<SharedNames>,
    names_revision: AtomicU64,
    /// The server lines each player asked not to be sent ([`SystemLine`] bits), by UUID: set by a mod
    /// (`player_hide_messages`), read by every hub, so a player's choice holds in every region.
    hidden_lines: Mutex<std::collections::HashMap<u128, u8>>,
    /// Numbers each hub of the server, for the names' journal.
    next_hub: AtomicU64,
    /// Profiles in `online` whose login reached play (`conn::play` queued their `Joined`):
    /// vanilla's `PlayerList.players`, as against a login that only holds a place so far
    /// (still configuring). A duplicate login kicks the former; against the latter it is
    /// refused at once, as `ServerConfigurationPacketListenerImpl.handleConfigurationFinished`
    /// refuses a profile already in.
    playing: Mutex<HashSet<u128>>,
    next: AtomicU32,
    stop: AtomicBool,
    random: Mutex<u64>,
    /// Connections accepted from the network whose thread still runs.
    connections: AtomicUsize,
    /// Those connections by counting key ([`address_key`]: an IPv6 /64 is one address).
    by_address: Mutex<HashMap<IpAddr, usize>>,
    /// Those not admitted yet (handshake, status, login up to `try_admit`), oldest first.
    waiting: Mutex<Vec<Waiting>>,
    next_connection: AtomicU64,
    /// Those whose play ended, waiting for their writer to finish.
    closing: AtomicUsize,
    /// Connections turned away since the last report of them, and when that was.
    turned_away: Mutex<(usize, Option<Instant>)>,
    /// How long configuration may wait on a client ([`conn::ConfigurationLimits`]).
    configuration_limits: Mutex<conn::ConfigurationLimits>,
    /// Public counting keys ([`address_key`]) by their connections waiting before a verified
    /// login or play.
    reserved: Mutex<HashMap<IpAddr, usize>>,
    /// How connections end before play, since the last report of them.
    tally: Mutex<flood::Tally>,
    /// Public addresses whose sockets keep closing without a byte (counted, not blocked).
    flood: Mutex<flood::Guard>,
    /// The time [`Self::tally`] and [`Self::flood`] read.
    clock: flood::Clock,
    /// A stop waits for a proxy to move the players out (`arrivals::StopWait`): no login comes in.
    shutting_down: AtomicBool,
    /// Whether a mod listens to `server_list_ping`: the game sets it each tick, and a status
    /// request is then put to the game thread ([`Self::status_for`]).
    status_hook: AtomicBool,
    /// The status requests waiting for the mods, oldest first.
    status_asks: Mutex<std::collections::VecDeque<StatusAsk>>,
    /// `MinecraftServer`'s cached status (`STATUS_EXPIRE_TIME_NANOS`): the
    /// last built parts and when. A ping inside the window is answered from
    /// them, however the players, motd or limits have since changed.
    status_cache: Mutex<Option<(Instant, StatusParts)>>,
    /// The players the join hooks have run for: only these may show in a status answer, as a
    /// mod may hide one only then.
    joined: Mutex<crate::fast_hash::FxHashSet<u128>>,
    /// The mods' say over a login connection's handshake (`player_handshake`).
    pub handshake: handshake_gate::Gate,
    /// Terrain view definitions and per-player assignments (anti-xray), shared across the server
    /// hub and every resident region hub.
    pub(in crate::lan) terrain: terrain_view::SharedViews,
}

/// What a status answer says: [`Shared::status_parts`] fills it as vanilla's
/// `MinecraftServer.buildServerStatus` does, the `server_list_ping` hook may change it, and
/// [`Shared::render_status`] writes it as `ServerStatus.CODEC` does.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusParts {
    /// The description, a component as JSON.
    pub description: crate::server::json::Json,
    /// The PNG of the server icon.
    pub favicon: Option<Vec<u8>>,
    pub online: i32,
    pub max_players: i32,
    /// The players' names and profile ids the list shows.
    pub sample: Vec<(String, u128)>,
    /// No `players` part at all.
    pub hide_players: bool,
}

/// One status request waiting for the mods: the game thread changes `parts` and answers on
/// `reply` (`None`: no answer at all).
pub struct StatusAsk {
    /// The client's protocol version, as its handshake stated it.
    pub protocol: i32,
    /// The host the client typed, cut at its first NUL; empty when it stated none.
    pub virtual_host: String,
    /// The peer's IP; None for the integrated server's own player.
    pub address: Option<IpAddr>,
    pub parts: StatusParts,
    pub reply: std::sync::mpsc::SyncSender<Option<StatusParts>>,
}

/// The most status requests that wait for the game at once; a request past it gets the plain answer.
const MAX_STATUS_ASKS: usize = 64;
/// How long a status request waits for the mods before the plain answer goes out.
const STATUS_HOOK_WAIT: Duration = Duration::from_millis(500);
/// `MinecraftServer.STATUS_EXPIRE_TIME_NANOS`: how long a built status is
/// reused before the next ping rebuilds it.
const STATUS_EXPIRE: Duration = Duration::from_secs(5);
/// The longest status answer a client reads (a `String` of 32767 UTF-16 units).
const STATUS_ANSWER_LIMIT: usize = 32767;
/// The most names a status answer's sample keeps from a mod.
pub const STATUS_SAMPLE_LIMIT: usize = 64;

impl Shared {
    /// The registries and tags a new connection is sent.
    pub fn sync(&self) -> Arc<data::SyncData> {
        self.sync.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// `/reload`: the data new connections are sent from now on.
    pub fn set_sync(&self, sync: Arc<data::SyncData>) {
        *self.sync.lock().unwrap_or_else(|e| e.into_inner()) = sync;
    }
    /// Allocate from the shared network and connectionless actor namespace.
    /// Exhaustion is permanent for this server; never wrap and reuse a token.
    pub fn next_id(&self) -> Option<u32> {
        let mut id = self.next.load(Ordering::Relaxed);
        loop {
            let next = id.checked_add(1)?;
            match self
                .next
                .compare_exchange_weak(id, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Some(id),
                Err(current) => id = current,
            }
        }
    }
    /// PlayerList.canPlayerLogin then disconnectAllPlayersWithProfile: the
    /// refusal reason, or None once the profile holds a place. A profile
    /// already playing is kicked and its place awaited.
    pub fn try_admit(
        &self,
        address: SocketAddr,
        uuid: u128,
        name: &str,
    ) -> Option<horizon_core::nbt::Tag> {
        self.try_admit_counted(address, uuid, name, None)
    }

    /// [`Self::try_admit`] for a network connection counted as `counted`: it takes the place and
    /// leaves the waiting list in one step under the lock [`Self::make_room`] closes connections
    /// under, so a full server can't close it in between. One make_room closed first gets no place.
    fn try_admit_counted(
        &self,
        address: SocketAddr,
        uuid: u128,
        name: &str,
        counted: Option<&Counted>,
    ) -> Option<horizon_core::nbt::Tag> {
        if self.shutting_down.load(Ordering::Relaxed) {
            return Some(translatable("multiplayer.disconnect.server_shutdown", &[]));
        }
        // IntegratedPlayerList.canPlayerLogin: the owner's name (ignoring case,
        // `isSingleplayerOwner`) is refused while a player of that name is online.
        if let Some((owner, _)) = &self.config.singleplayer_profile
            && owner.eq_ignore_ascii_case(name)
            && self
                .online
                .lock()
                .unwrap()
                .iter()
                .any(|(_, online, _)| online.eq_ignore_ascii_case(name))
        {
            return Some(translatable("multiplayer.disconnect.name_taken", &[]));
        }
        if let Some(gate) = &self.config.gate
            && let Some(reason) = gate(address, uuid, name)
        {
            return Some(reason);
        }
        let bypass = self.config.bypasses_limit.as_ref().is_some_and(|b| b(uuid));
        // The full check, the duplicate check and taking the place happen under one lock, so
        // two logins as one profile can't both get in. What a duplicate login does with the
        // holder follows vanilla's two stages. At login, `disconnectAllPlayersWithProfile`
        // kicks a profile already playing and the new login waits for its place; a profile
        // only holding a place so far (a concurrent login still configuring) is no player to
        // kick, and `handleConfigurationFinished` refuses the duplicate login at once instead.
        // Kicking the latter could disconnect the login that just won, once it reached play.
        let mut deadline: Option<std::time::Instant> = None;
        let mut kicked = false;
        loop {
            {
                let mut online = self.online.lock().unwrap();
                if online.len() >= self.max_players() && !bypass {
                    return Some(translatable("multiplayer.disconnect.server_full", &[]));
                }
                if !online.iter().any(|(u, _, _)| *u == uuid) {
                    if counted.is_some_and(|counted| !self.leave_waiting(counted)) {
                        return Some(translatable("multiplayer.disconnect.server_full", &[]));
                    }
                    online.push((uuid, name.to_owned(), true));
                    return None;
                }
                if deadline.is_none() {
                    if !self.playing.lock().unwrap().contains(&uuid) {
                        return Some(translatable("multiplayer.disconnect.duplicate_login", &[]));
                    }
                    deadline = Some(std::time::Instant::now() + Duration::from_secs(30));
                }
            }
            if !kicked {
                // Only a kick the hub received counts: a dropped one is retried until the
                // deadline, never assumed sent.
                kicked = self
                    .events
                    .send_over_budget(NetEvent::Duplicate(uuid))
                    .is_ok();
            }
            if std::time::Instant::now() > deadline.unwrap() {
                return Some(translatable("multiplayer.disconnect.slow_login", &[]));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// A stop has begun: every login from now on is refused as the server's shutdown.
    pub fn refuse_logins(&self) {
        self.shutting_down.store(true, Ordering::Relaxed);
    }
    pub fn motd(&self) -> String {
        self.motd.lock().unwrap().clone()
    }
    pub fn set_motd(&self, motd: String) {
        *self.motd.lock().unwrap() = motd;
    }
    pub fn max_players(&self) -> usize {
        self.max_players.load(Ordering::Relaxed)
    }
    /// `PlayerList.setMaxPlayers`: change the limit used by new logins and status responses.
    pub fn set_max_players(&self, max_players: usize) {
        self.max_players.store(max_players, Ordering::Relaxed);
    }
    /// `DedicatedServer.setHidesOnlinePlayers`: change whether status responses include player names.
    pub fn hide_online_players(&self) -> bool {
        self.hide_online_players.load(Ordering::Relaxed)
    }
    pub fn set_hide_online_players(&self, hide: bool) {
        self.hide_online_players.store(hide, Ordering::Relaxed);
    }
    /// `DedicatedServer.setRepliesToStatus`: change whether status pings are answered.
    pub fn enable_status(&self) -> bool {
        self.enable_status.load(Ordering::Relaxed)
    }
    pub fn set_enable_status(&self, enable: bool) {
        self.enable_status.store(enable, Ordering::Relaxed);
    }
    pub fn accepts_transfers(&self) -> bool {
        self.accepts_transfers.load(Ordering::Relaxed)
    }
    /// `DedicatedServer.setAcceptsTransfers`: the handshake of a transfer is accepted or turned
    /// away from now on.
    pub fn set_accepts_transfers(&self, accept: bool) {
        self.accepts_transfers.store(accept, Ordering::Relaxed);
    }
    pub fn release(&self, uuid: u128) {
        self.online.lock().unwrap().retain(|(u, _, _)| *u != uuid);
        self.playing.lock().unwrap().remove(&uuid);
        self.joined.lock().unwrap().remove(&uuid);
    }
    /// The join hooks have run for `uuid`: a status answer may count and name them from now.
    pub fn mark_joined(&self, uuid: u128) {
        self.joined.lock().unwrap().insert(uuid);
    }
    /// The login of `uuid` reached play: a duplicate login may now kick it (see `playing`).
    /// Marked after its `Joined` is queued, so a kick sent from here on is queued behind it
    /// and the hub finds the guest to kick.
    fn mark_playing(&self, uuid: u128) {
        self.playing.lock().unwrap().insert(uuid);
    }
    /// `ServerPlayer.updateOptions`: whether the player's client allows server listings, which
    /// `MinecraftServer.buildPlayerStatus` reads for the status sample.
    pub fn set_listed(&self, uuid: u128, listed: bool) {
        for entry in self.online.lock().unwrap().iter_mut() {
            if entry.0 == uuid {
                entry.2 = listed;
            }
        }
    }
    pub fn online(&self) -> usize {
        self.online.lock().unwrap().len()
    }
    /// Includes a login that has taken a place but has not reached play yet, in any region.
    pub fn has_login(&self, uuid: u128) -> bool {
        self.online.lock().unwrap().iter().any(|e| e.0 == uuid)
    }
    /// Who a status answer may count and name: anyone can ask one, so no player hidden from
    /// an ordinary player. [`Self::online`] still counts them against the player limit.
    fn listed_online(&self) -> Vec<(u128, String, bool)> {
        let mut online = self.online.lock().unwrap().clone();
        let joined = self.joined.lock().unwrap();
        let names = self.names.lock().unwrap();
        online.retain(|(uuid, ..)| {
            joined.contains(uuid) && names.hidden.get(uuid).is_none_or(|&level| level == 0)
        });
        online
    }
    fn next_random(&self, bound: usize) -> usize {
        let mut r = self.random.lock().unwrap();
        *r = r
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((*r >> 33) as usize) % bound.max(1)
    }
    /// The status response (MinecraftServer.buildServerStatus encoded with
    /// ServerStatus.CODEC): description, players with up to 12 shuffled
    /// names, version, favicon and enforcesSecureChat when true.
    pub fn status_json(&self) -> String {
        self.status_json_for(PROTOCOL_VERSION)
    }
    /// [`Self::status_json`] stating `protocol`: an older client's own, when it may join.
    pub fn status_json_for(&self, protocol: i32) -> String {
        self.render_status(&self.status_parts(), protocol)
    }
    /// What `MinecraftServer.buildServerStatus` puts in the answer, before the mods change it:
    /// rebuilt at most once per [`STATUS_EXPIRE`], as vanilla caches the whole
    /// status (description, players and sample included), so a ping inside
    /// the window sees the status as of the build, not of the moment.
    pub fn status_parts(&self) -> StatusParts {
        // Hold the cache lock across the check, the build and the publish,
        // reading the clock only once it is held: two concurrent pings that
        // both miss must not build twice in one window, nor let the slower
        // build publish over the newer entry. `build_status_parts` never
        // takes this lock, so holding it across the build cannot deadlock.
        let mut cache = self.status_cache.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.clock.now();
        if let Some((built, parts)) = cache.as_ref()
            && now.duration_since(*built) < STATUS_EXPIRE
        {
            return parts.clone();
        }
        let parts = self.build_status_parts();
        *cache = Some((now, parts.clone()));
        parts
    }
    /// One fresh status build: [`Self::status_parts`] without the cache.
    fn build_status_parts(&self) -> StatusParts {
        use crate::server::json::Json;
        let online = self.listed_online();
        let mut sample = Vec::new();
        if !self.hide_online_players() && !online.is_empty() {
            let size = online.len().min(12);
            let offset = self.next_random(online.len() - size + 1);
            let mut picked: Vec<(u128, String, bool)> = online[offset..offset + size].to_vec();
            for i in (1..picked.len()).rev() {
                let j = self.next_random(i + 1);
                picked.swap(i, j);
            }
            // ANONYMOUS_PLAYER_PROFILE for a player who allows no listing.
            sample = picked
                .into_iter()
                .map(|(u, n, listed)| {
                    if listed {
                        (n, u)
                    } else {
                        ("Anonymous Player".to_owned(), 0)
                    }
                })
                .collect();
        }
        StatusParts {
            description: Json::String(self.motd.lock().unwrap().clone()),
            favicon: self.config.favicon.clone(),
            online: i32::try_from(online.len()).unwrap_or(i32::MAX),
            max_players: i32::try_from(self.max_players()).unwrap_or(i32::MAX),
            sample,
            hide_players: false,
        }
    }
    /// `ServerStatus.CODEC`: the description, players with their sample, version, favicon,
    /// enforcesSecureChat when true and contact when configured.
    pub fn render_status(&self, parts: &StatusParts, protocol: i32) -> String {
        use crate::server::json::Json;
        let mut status = vec![("description".to_owned(), parts.description.clone())];
        if !parts.hide_players {
            let mut players = vec![
                (
                    "max".to_owned(),
                    Json::Number(parts.max_players.to_string()),
                ),
                ("online".to_owned(), Json::Number(parts.online.to_string())),
            ];
            if !parts.sample.is_empty() {
                players.push((
                    "sample".to_owned(),
                    Json::Array(
                        parts
                            .sample
                            .iter()
                            .map(|(n, u)| {
                                Json::Object(vec![
                                    ("id".to_owned(), Json::String(uuid_string(*u))),
                                    ("name".to_owned(), Json::String(n.clone())),
                                ])
                            })
                            .collect(),
                    ),
                ));
            }
            status.push(("players".to_owned(), Json::Object(players)));
        }
        status.push((
            "version".to_owned(),
            Json::Object(vec![
                ("name".to_owned(), Json::String(GAME_VERSION.to_owned())),
                ("protocol".to_owned(), Json::Number(protocol.to_string())),
            ]),
        ));
        if let Some(icon) = &parts.favicon {
            status.push((
                "favicon".to_owned(),
                Json::String(format!("data:image/png;base64,{}", base64(icon))),
            ));
        }
        if self.config.enforces_secure_chat() {
            status.push(("enforcesSecureChat".to_owned(), Json::Bool(true)));
        }
        if !self.config.status_contact_details.is_empty() {
            status.push((
                "contact".to_owned(),
                Json::String(self.config.status_contact_details.clone()),
            ));
            // Vanilla's stringUtf8(32767) counts UTF-16 units: a contact that
            // pushes the whole answer past it would make every ping unreadable,
            // so it is dropped (logged once) and the rest still answers. This
            // covers status_for's plain and fallback answers too, which render
            // through here.
            let encoded = Json::Object(status.clone()).compact();
            if encoded.encode_utf16().count() > STATUS_ANSWER_LIMIT {
                static CONTACT_TOO_LONG: AtomicBool = AtomicBool::new(false);
                if !CONTACT_TOO_LONG.swap(true, Ordering::Relaxed) {
                    log::warn!("[lan] status-contact-details too long; omitting contact");
                }
                status.pop();
            }
        }
        Json::Object(status).compact()
    }
    /// Whether a mod listens to `server_list_ping` (the game sets it each tick).
    pub fn set_status_hook(&self, listened: bool) {
        self.status_hook.store(listened, Ordering::Relaxed);
    }
    /// The status requests the game has to put to the mods, oldest first.
    pub fn take_status_asks(&self) -> Vec<StatusAsk> {
        self.status_asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect()
    }
    /// The answer to a status request that stated `protocol`, as shown to a client that states
    /// `shown` ([`Self::status_json_for`]): with a mod listening, the game thread changes it
    /// first (`server_list_ping`). `None`: no answer, the mods canceled it. The plain answer goes
    /// out when the mods take longer than [`STATUS_HOOK_WAIT`], too many requests wait, or what
    /// they made is longer than a client reads.
    pub fn status_for(
        &self,
        protocol: i32,
        shown: i32,
        address: Option<IpAddr>,
        virtual_host: &str,
    ) -> Option<String> {
        let parts = self.status_parts();
        if !self.status_hook.load(Ordering::Relaxed) {
            return Some(self.render_status(&parts, shown));
        }
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        {
            let mut asks = self.status_asks.lock().unwrap_or_else(|e| e.into_inner());
            if asks.len() >= MAX_STATUS_ASKS {
                return Some(self.render_status(&parts, shown));
            }
            asks.push_back(StatusAsk {
                protocol,
                virtual_host: virtual_host.to_owned(),
                address,
                parts: parts.clone(),
                reply,
            });
        }
        match answer.recv_timeout(STATUS_HOOK_WAIT) {
            Ok(Some(changed)) => {
                let json = self.render_status(&changed, shown);
                // Vanilla's `ByteBufCodecs.stringUtf8(32767)` counts UTF-16 units, not characters.
                if json.encode_utf16().count() <= STATUS_ANSWER_LIMIT {
                    Some(json)
                } else {
                    Some(self.render_status(&parts, shown))
                }
            }
            Ok(None) => None,
            Err(_) => Some(self.render_status(&parts, shown)),
        }
    }
}

/// java.util.Base64.getEncoder (padded, no line breaks).
pub fn base64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(char::from(A[(n >> 18) as usize & 63]));
        out.push(char::from(A[(n >> 12) as usize & 63]));
        out.push(if chunk.len() > 1 {
            char::from(A[(n >> 6) as usize & 63])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(A[n as usize & 63])
        } else {
            '='
        });
    }
    out
}

/// A running LAN server.
/// A placed player as every hub sees them: their connection, tab list entry and latency.
#[derive(Clone)]
pub struct RosterEntry {
    pub conn: u32,
    pub uuid: u128,
    /// The player's server username (`Guest::name`), kept separately from `info.name` which may
    /// carry a mod's tab-list `profile_name` override.
    pub name: String,
    /// The player's entity id: ids are the server's, one counter for every hub, so it names the player everywhere.
    pub entity_id: u32,
    pub sender: PlayerSender,
    pub info: play::PlayerInfo,
    pub latency: Arc<std::sync::atomic::AtomicI32>,
    pub permission: u8,
    /// The debug sample subscriptions the player asked for, kept for emitters on other hubs.
    pub debug_subscriptions: Vec<i32>,
    /// The player's client chat visibility (`0` = full chat, `1` = system only, `2` = hidden).
    pub chat_visibility: i32,
    /// The scoreboard as this player's client has it, while the player is in another hub than the one whose tick
    /// sends the scoreboard (None: the player's own hub keeps it).
    pub scoreboard: Option<scoreboard::View>,
    /// Where the player stood at the end of their hub's last tick (None until the hub has ticked with them).
    /// Another region reads it without asking: a command that names the player as a destination (`/tp`) finds
    /// them in a function or an `execute` chain too, at most one tick behind.
    pub place: Option<RosterPlace>,
}

impl RosterEntry {
    /// The player's Tab list entry, with their latency now.
    fn info_now(&self) -> play::PlayerInfo {
        play::PlayerInfo {
            latency: Some(self.latency.load(Ordering::Relaxed)),
            ..self.info.clone()
        }
    }
}

/// Where a player stood at the end of their hub's last tick.
#[derive(Clone, Debug, PartialEq)]
pub struct RosterPlace {
    pub dimension: horizon_core::LevelName,
    pub position: [f64; 3],
    /// Their eyes above `position`, by their pose.
    pub eye_height: f64,
    pub rotation: [f32; 2],
    /// Their health and game mode then, for the native mods of the other hubs (`FarPlayer`).
    pub health: f32,
    pub game_mode: i32,
    /// They watch the End credits, out of every level (`Guest::won_game`).
    pub won_game: bool,
    /// Whether this player's pearl may leave the End from another region.
    pub seen_credits: bool,
}

/// A player another hub holds, as the roster has them: what a native mod running in this hub reads of them
/// (game/modding/native_far_players.rs), at most one tick old.
#[derive(Clone)]
pub struct FarPlayer {
    pub conn: u32,
    /// Their connection: what is sent to them through it goes after what their hub sent.
    pub sender: PlayerSender,
    pub uuid: u128,
    pub entity_id: u32,
    pub name: String,
    pub permission: u8,
    pub place: Option<RosterPlace>,
}

impl FarPlayer {
    fn of(e: &RosterEntry) -> Self {
        Self {
            conn: e.conn,
            sender: e.sender.clone(),
            uuid: e.uuid,
            entity_id: e.entity_id,
            name: e.name.clone(),
            permission: e.permission,
            place: e.place.clone(),
        }
    }
}

/// What a native mod set of a player's names and visibility, for every hub of the server: a nickname, a Tab list
/// name, a hide level. Each hub keeps its own copy (`Hub::nicknames`, `list_names`, `hidden`) and takes the
/// changes another hub made at its next tick (`Hub::sync_shared_names`), so a mod in one region renames or hides a
/// player held in another.
#[derive(Default)]
pub struct SharedNames {
    pub nicknames: std::collections::HashMap<u128, String>,
    pub list_names: std::collections::HashMap<u128, crate::text::Text>,
    pub hidden: crate::fast_hash::FxHashMap<u128, u8>,
    /// Players hidden by a permission node (`player_hide_node`), by UUID, and the node that lets a
    /// viewer see them. Shared across hubs alongside `hidden` (`Hub::NODE_HIDDEN`) so every region
    /// evaluates viewer sight and can clear a node hide regardless of where it was set.
    pub node_hidden: std::collections::HashMap<u128, mod_api::PermissionNode>,
    /// The latest changes, oldest first: revision, the hub that made it, the player.
    journal: std::collections::VecDeque<(u64, u64, u128)>,
}

/// A server line a player can ask not to be sent: what happened to someone else, or a private message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemLine {
    Join,
    Leave,
    Death,
    Advancement,
    /// A `/msg`, `/tell` or `/w` from another player.
    Whisper,
}

impl SystemLine {
    pub const ALL: [SystemLine; 5] = [
        Self::Join,
        Self::Leave,
        Self::Death,
        Self::Advancement,
        Self::Whisper,
    ];
    pub const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The most changes [`SharedNames`] keeps; a hub further behind copies the whole set.
const NAMES_JOURNAL: usize = 512;

/// What changed of the shared names since a hub last looked.
pub enum NamesSince {
    /// Nothing.
    Nothing,
    /// These players' entries, changed by another hub.
    Players(Vec<u128>),
    /// More than the journal holds: everything.
    All,
}

impl Shared {
    /// Records where the players of one hub stand (`places`: connection and place): every tick, from
    /// [`hub::Hub::end_tick`].
    pub fn roster_set_places(&self, places: &[(u32, RosterPlace)]) {
        if places.is_empty() {
            return;
        }
        let mut roster = self.roster.lock().unwrap();
        for e in roster.iter_mut() {
            if let Some((_, place)) = places.iter().find(|(conn, _)| *conn == e.conn)
                && e.place.as_ref() != Some(place)
            {
                e.place = Some(place.clone());
            }
        }
    }
    /// The scoreboard a player's client has, kept here while a region holds the player.
    pub fn roster_lend_scoreboard(&self, conn: u32, view: scoreboard::View) {
        if let Some(e) = self
            .roster
            .lock()
            .unwrap()
            .iter_mut()
            .find(|e| e.conn == conn)
        {
            e.scoreboard = Some(view);
        }
    }
    /// The scoreboard a player's client has, kept while another game holds them, unless the entry keeps one
    /// already (a player handed on from one region to another: the kept view is the one the server updates).
    pub fn roster_keep_scoreboard(&self, conn: u32, view: &scoreboard::View) {
        if let Some(e) = self
            .roster
            .lock()
            .unwrap()
            .iter_mut()
            .find(|e| e.conn == conn && e.scoreboard.is_none())
        {
            e.scoreboard = Some(view.clone());
        }
    }
    /// The scoreboard kept for a player coming home (and the entry stops keeping one).
    pub fn roster_return_scoreboard(&self, conn: u32) -> Option<scoreboard::View> {
        self.roster
            .lock()
            .unwrap()
            .iter_mut()
            .find(|e| e.conn == conn)
            .and_then(|e| e.scoreboard.take())
    }
    /// Sends the scoreboard changes since each kept view to the players whose connection `own` does not hold.
    pub fn roster_sync_scoreboard(&self, own: impl Fn(u32) -> bool, view: &scoreboard::View) {
        for e in self
            .roster
            .lock()
            .unwrap()
            .iter_mut()
            .filter(|e| !own(e.conn))
        {
            let Some(old) = e.scoreboard.as_ref().filter(|old| *old != view) else {
                continue;
            };
            for packet in old.changes(view) {
                e.sender.send(packet.encode());
            }
            e.scoreboard = Some(view.clone());
        }
    }
    /// Adds or replaces a player's roster entry.
    pub fn roster_set(&self, entry: RosterEntry) {
        let mut roster = self.roster.lock().unwrap();
        match roster.iter_mut().find(|e| e.conn == entry.conn) {
            Some(e) => {
                let kept = e.scoreboard.take();
                let place = e.place.take();
                *e = entry;
                e.scoreboard = kept;
                if e.place.is_none() {
                    e.place = place;
                }
            }
            // A hub that lost its players (the watchdog) or still handles a leave can't bring one back.
            None if entry.sender.has_left() => {}
            None => {
                roster.push(entry);
                self.roster_revision.fetch_add(1, Ordering::Release);
            }
        }
    }
    /// Replaces the debug sample subscriptions kept for a player in the roster.
    pub fn roster_set_debug_subscriptions(&self, conn: u32, subscriptions: &[i32]) {
        let mut roster = self.roster.lock().unwrap();
        if let Some(entry) = roster.iter_mut().find(|entry| entry.conn == conn) {
            entry.debug_subscriptions.clear();
            entry.debug_subscriptions.extend_from_slice(subscriptions);
        }
    }
    /// Subscribers of `subscription` held by other hubs, before the permission gate:
    /// `(conn, uuid, permission, sender)`.
    pub fn roster_debug_targets(
        &self,
        subscription: i32,
        own: impl Fn(u32) -> bool,
    ) -> Vec<(u32, u128, u8, PlayerSender)> {
        self.roster
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| !own(entry.conn) && entry.debug_subscriptions.contains(&subscription))
            .map(|entry| {
                (
                    entry.conn,
                    entry.uuid,
                    entry.permission,
                    entry.sender.clone(),
                )
            })
            .collect()
    }
    pub fn roster_has(&self, conn: u32) -> bool {
        self.roster.lock().unwrap().iter().any(|e| e.conn == conn)
    }
    /// Drops a player's roster entry (they left).
    pub fn roster_remove(&self, conn: u32) {
        let mut roster = self.roster.lock().unwrap();
        if let Some(i) = roster.iter().position(|e| e.conn == conn) {
            roster.remove(i).sender.mark_left();
            self.roster_revision.fetch_add(1, Ordering::Release);
        }
    }
    /// Brings the entries `update` changes up to date, before anyone is told: who is sent an entry from
    /// now on gets it as it is. The latency is always read anew ([`RosterEntry::info_now`]).
    fn roster_update(&self, update: &play::PlayerInfoUpdate) {
        let mut roster = self.roster.lock().unwrap();
        let mut changed = false;
        for new in &update.entries {
            for e in roster.iter_mut().filter(|e| e.uuid == new.uuid) {
                let mut info = e.info.clone();
                if update.actions & 0x02 != 0 {
                    info.chat_session.clone_from(&new.chat_session);
                }
                if update.actions & 0x04 != 0 {
                    info.game_mode = new.game_mode;
                }
                if update.actions & 0x20 != 0 {
                    info.display_name.clone_from(&new.display_name);
                }
                if update.actions & 0x80 != 0 {
                    info.show_hat = new.show_hat;
                }
                if info != e.info {
                    e.info = info;
                    changed = true;
                }
            }
        }
        if changed {
            self.roster_revision.fetch_add(1, Ordering::Release);
        }
    }
    /// Changes when a player enters or leaves the roster, or an entry in it changes.
    pub(crate) fn roster_revision(&self) -> u64 {
        self.roster_revision.load(Ordering::Acquire)
    }
    /// A player of another hub (one `own` does not hold) that `hit` picks.
    pub fn roster_far(
        &self,
        own: impl Fn(u32) -> bool,
        hit: impl Fn(&RosterEntry) -> bool,
    ) -> Option<FarPlayer> {
        self.roster
            .lock()
            .unwrap()
            .iter()
            .find(|e| !own(e.conn) && hit(e))
            .map(FarPlayer::of)
    }
    /// Every player of the other hubs, in the roster's order.
    pub fn roster_far_all(&self, own: impl Fn(u32) -> bool) -> Vec<FarPlayer> {
        self.roster
            .lock()
            .unwrap()
            .iter()
            .filter(|e| !own(e.conn))
            .map(FarPlayer::of)
            .collect()
    }
    /// Visit `(entity_id, uuid)` of every player of the other hubs, without cloning
    /// [`FarPlayer`] names, places or senders.
    pub fn roster_far_ids(&self, own: impl Fn(u32) -> bool, mut visit: impl FnMut(u32, u128)) {
        for e in self.roster.lock().unwrap().iter() {
            if !own(e.conn) {
                visit(e.entity_id, e.uuid);
            }
        }
    }
    /// The far-terrain seat of `conn` if they are in the roster for `dimension` (or have no
    /// recorded place yet), so a terrain-view change on another hub can unsettle it at once.
    pub fn roster_far_seat(&self, conn: u32, dimension: &str) -> Option<Arc<crate::lod_net::Seat>> {
        self.roster
            .lock()
            .unwrap()
            .iter()
            .find(|e| {
                e.conn == conn
                    && e.place
                        .as_ref()
                        .is_none_or(|p| p.dimension.as_str() == dimension)
            })
            .and_then(|e| e.sender.far_seat())
    }
    /// A number of its own for a new hub.
    pub fn hub_number(&self) -> u64 {
        self.next_hub.fetch_add(1, Ordering::Relaxed)
    }
    /// Whether `uuid` asked not to be sent the server line `line`.
    pub fn hides_line(&self, uuid: u128, line: SystemLine) -> bool {
        self.hidden_lines
            .lock()
            .unwrap()
            .get(&uuid)
            .is_some_and(|mask| mask & line.bit() != 0)
    }
    /// The lines `uuid` asked not to be sent, as [`SystemLine::bit`]s.
    pub fn hidden_lines_of(&self, uuid: u128) -> u8 {
        self.hidden_lines
            .lock()
            .unwrap()
            .get(&uuid)
            .copied()
            .unwrap_or(0)
    }
    /// Sets the lines `uuid` is not sent (0: all of them).
    pub fn set_hidden_lines(&self, uuid: u128, mask: u8) {
        let mut lines = self.hidden_lines.lock().unwrap();
        if mask == 0 {
            lines.remove(&uuid);
        } else {
            lines.insert(uuid, mask);
        }
    }
    /// The revision of the shared names: a hub that has seen it has nothing to take.
    pub fn names_revision(&self) -> u64 {
        self.names_revision.load(Ordering::Acquire)
    }
    /// The shared names, if they are still at `revision`: they stay there while this is held.
    fn names_at(&self, revision: u64) -> Option<std::sync::MutexGuard<'_, SharedNames>> {
        let names = self.names.lock().unwrap();
        (self.names_revision() == revision).then_some(names)
    }
    /// Hub `hub` changed `uuid`'s names or hide: `write` changes the shared set. The new revision.
    pub fn change_names(&self, hub: u64, uuid: u128, write: impl FnOnce(&mut SharedNames)) -> u64 {
        let mut names = self.names.lock().unwrap();
        write(&mut names);
        let revision = self.names_revision.load(Ordering::Relaxed) + 1;
        names.journal.push_back((revision, hub, uuid));
        if names.journal.len() > NAMES_JOURNAL {
            names.journal.pop_front();
        }
        self.names_revision.store(revision, Ordering::Release);
        drop(names);
        // A vanish must not leave the name in the cached status answer.
        *self.status_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        revision
    }
    /// What changed after revision `seen` that hub `hub` did not make, with the set to read it from, and the
    /// revision now.
    pub fn names_since<T>(
        &self,
        hub: u64,
        seen: u64,
        read: impl FnOnce(&SharedNames, NamesSince) -> T,
    ) -> (T, u64) {
        let names = self.names.lock().unwrap();
        let now = self.names_revision.load(Ordering::Relaxed);
        let since = if now == seen {
            NamesSince::Nothing
        } else if names.journal.front().is_none_or(|e| e.0 > seen + 1) {
            NamesSince::All
        } else {
            let mut players: Vec<u128> = Vec::new();
            for &(_, by, uuid) in names.journal.iter().filter(|e| e.0 > seen) {
                if by != hub && !players.contains(&uuid) {
                    players.push(uuid);
                }
            }
            NamesSince::Players(players)
        };
        (read(&names, since), now)
    }
    /// Whether any roster entry's connection is one `own` does not hold, without copying the entries.
    pub fn has_roster_others(&self, own: impl Fn(u32) -> bool) -> bool {
        self.roster.lock().unwrap().iter().any(|e| !own(e.conn))
    }
    /// The roster entries whose connection `own` does not hold: the players of the other hubs.
    pub fn roster_others(&self, own: impl Fn(u32) -> bool) -> Vec<RosterEntry> {
        self.roster
            .lock()
            .unwrap()
            .iter()
            .filter(|e| !own(e.conn))
            .cloned()
            .collect()
    }
}

pub struct Lan {
    pub shared: Arc<Shared>,
    events: crate::net::ingress::Consumer<NetEvent>,
    pub port: u16,
    listener: Option<JoinHandle<()>>,
    /// Stops the accept loop alone: local connections stay.
    listener_stop: Arc<AtomicBool>,
    /// The multicast announcement (LanServerPinger); absent when the socket failed.
    _pinger: Option<discovery::Pinger>,
    /// A handle for a region's hub ([`Lan::detached`]): it closes nothing when dropped.
    detached: bool,
}
impl Lan {
    /// A handle on this server's connections for a region's hub on another thread: the same players' connections
    /// and shared state, no listener and no events of its own (the server's hub reads the network); dropping it
    /// closes nothing.
    pub fn detached(&self) -> Self {
        let (_, events) = event_channel();
        Self {
            shared: self.shared.clone(),
            events,
            port: self.port,
            listener: None,
            listener_stop: Arc::new(AtomicBool::new(false)),
            _pinger: None,
            detached: true,
        }
    }
    /// Listen on `port` (0 picks a free one).
    pub fn start(
        sync: Arc<data::SyncData>,
        port: u16,
        motd: String,
        max_players: usize,
    ) -> io::Result<Self> {
        Self::start_with(sync, NetConfig::lan(port, motd, max_players))
    }
    /// ServerConnectionListener.startTcpServerListener with a configuration.
    pub fn start_with(sync: Arc<data::SyncData>, config: NetConfig) -> io::Result<Self> {
        Self::start_far(sync, config, None)
    }
    /// [`Self::start_with`] for a server whose Horizon players ask `far` for far terrain
    /// (`lod_net`): their requests are answered on their connections' threads.
    pub fn start_far(
        sync: Arc<data::SyncData>,
        config: NetConfig,
        far: Option<crate::lod_net::Front>,
    ) -> io::Result<Self> {
        let (tx, events) = event_channel();
        let (listen, port, announce) = (config.listen, config.port, config.announce);
        let hide_online_players = config.hide_online_players;
        let enable_status = config.enable_status;
        let shared = Arc::new(Shared {
            payload_local: crate::raw_payloads::Local::capture(crate::raw_payloads::Side::Server)
                .map_err(io::Error::other)?,
            chunk_refs: Default::default(),
            sync: Mutex::new(sync),
            events: tx,
            motd: Mutex::new(config.motd.clone()),
            max_players: AtomicUsize::new(config.max_players),
            hide_online_players: AtomicBool::new(hide_online_players),
            enable_status: AtomicBool::new(enable_status),
            accepts_transfers: AtomicBool::new(config.accepts_transfers),
            online: Mutex::new(Vec::new()),
            roster: Mutex::new(Vec::new()),
            roster_revision: AtomicU64::new(0),
            restart: Mutex::default(),
            names: Mutex::new(SharedNames::default()),
            names_revision: AtomicU64::new(0),
            hidden_lines: Mutex::new(std::collections::HashMap::new()),
            next_hub: AtomicU64::new(1),
            playing: Mutex::new(HashSet::new()),
            next: AtomicU32::new(1),
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            by_address: Mutex::new(HashMap::new()),
            waiting: Mutex::new(Vec::new()),
            next_connection: AtomicU64::new(0),
            closing: AtomicUsize::new(0),
            turned_away: Mutex::new((0, None)),
            configuration_limits: Mutex::default(),
            reserved: Mutex::new(HashMap::new()),
            tally: Mutex::default(),
            flood: Mutex::default(),
            clock: flood::Clock::default(),
            shutting_down: AtomicBool::new(false),
            status_hook: AtomicBool::new(false),
            status_asks: Mutex::new(std::collections::VecDeque::new()),
            status_cache: Mutex::new(None),
            joined: Default::default(),
            handshake: handshake_gate::Gate::default(),
            terrain: terrain_view::SharedViews::default(),
            random: Mutex::new(horizon_java_properties::now_millis() as u64 | 1),
            far,
            config,
        });
        let mut lan = Self {
            shared,
            events,
            port: 0,
            listener: None,
            listener_stop: Arc::new(AtomicBool::new(false)),
            _pinger: None,
            detached: false,
        };
        if listen {
            lan.listen(port, announce)?;
        }
        Ok(lan)
    }
    /// Start accepting connections on `port` (0 picks a free one), and
    /// announce the world on the local network when `announce`
    /// (`IntegratedServer.publishServer`'s LanServerPinger). Returns the port.
    pub fn listen(&mut self, port: u16, announce: bool) -> io::Result<u16> {
        if self.listener.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "already listening",
            ));
        }
        let listener = Self::bind(self.shared.config.bind, port)?;
        self.listen_on(listener, announce)
    }
    /// The socket [`Lan::listen`] accepts on, bound ahead so that a failure
    /// can be reported before the hub is at hand.
    pub fn bind(address: Option<std::net::IpAddr>, port: u16) -> io::Result<TcpListener> {
        let listener = match address {
            Some(address) => TcpListener::bind((address, port))?,
            None if test_loopback() => TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?,
            None => bind_any(port, horizon_protocol::connection::bind_dual_stack)?,
        };
        listener.set_nonblocking(true)?;
        Ok(listener)
    }
    /// [`Lan::listen`] on a socket already bound.
    pub fn listen_on(&mut self, listener: TcpListener, announce: bool) -> io::Result<u16> {
        if self.listener.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "already listening",
            ));
        }
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let (accept_shared, accept_stop) = (self.shared.clone(), stop.clone());
        let thread = spawn_accept(move || accept_loop(listener, accept_shared, &accept_stop))?;
        self._pinger = if announce && !test_loopback() {
            discovery::Pinger::start(self.shared.motd(), port).ok()
        } else {
            None
        };
        self.listener = Some(thread);
        self.listener_stop = stop;
        self.port = port;
        Ok(port)
    }
    /// Stop accepting connections and announcing; connections already in
    /// (the local one included) stay.
    pub fn stop_listening(&mut self) {
        self.listener_stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.listener.take() {
            let _ = t.join();
        }
        self._pinger = None;
        self.port = 0;
    }
    /// Whether connections from the network are accepted.
    pub fn listening(&self) -> bool {
        self.listener.is_some()
    }
    /// `Connection.connectToLocalServer`: a connection through memory, its
    /// server end served on its own thread like an accepted socket.
    pub fn connect_local(&self) -> io::Result<horizon_protocol::connection::Pipe> {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        let shared = self.shared.clone();
        // Configuration payload handlers of wasm mods run on this thread.
        horizon_guest_stack::spawn("horizon-local-conn".into(), move || {
            if let Err(e) = conn::serve_local(server, shared)
                && std::env::var_os("HORIZON_NET_DEBUG").is_some()
            {
                log::warn!("[lan] local: {e}");
            }
        })?;
        Ok(client)
    }
    /// Everything the connection threads reported since the last call.
    pub fn poll(&self) -> Vec<crate::net::ingress::OwnedReceipt<NetEvent>> {
        self.events.take_turn()
    }
    pub fn stop(&mut self) {
        if self.detached {
            return;
        }
        self.shared.stop.store(true, Ordering::Relaxed);
        self.stop_listening();
    }
}
impl Drop for Lan {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Connections from the network accepted beyond the server's player limit.
const SPARE_CONNECTIONS: usize = 64;

/// Connections from one address at once (a household or a school behind one address plays well
/// under it): past it a new one is closed, so that one machine can't take the places
/// [`SPARE_CONNECTIONS`] leaves for everyone's logins and server-list pings. Not for a local or
/// private address: a proxy, a tunnel or a container's port forward hands every player over from
/// one of those. An IPv6 /64 is one address ([`address_key`]), as the proxy and RCON count it.
const PER_ADDRESS: usize = 10;

/// Of those, the connections one public address (an IPv6 /64, as [`PER_ADDRESS`]) may have
/// waiting before a verified login or play: a client opens one to join and one to ping, a
/// household a few. Past it a new one is closed at once. Not for a local or private address, as
/// [`PER_ADDRESS`].
const BEFORE_PLAY_PER_ADDRESS: usize = 3;

/// The address a connection counts under: an IPv4 address (an IPv4-mapped IPv6 address as IPv4
/// too, as it arrives on the dual-stack listener), or an IPv6 address's /64 prefix, which one
/// home or host holds whole, so addresses rotated inside it don't get fresh places. As the
/// proxy's `source` and RCON's `rate_key`.
///
/// Judge whether an address may be many ([`shared_address`]) on the address itself, never on
/// its key: grouping turns `::1` into `::`, which is no longer loopback.
fn address_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(std::net::Ipv6Addr::from(
            u128::from(v6) & !(u64::MAX as u128),
        )),
        v4 => v4,
    }
}

/// Whether connections from `ip` may be many: it is this machine or the local network's.
fn shared_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| shared_address(IpAddr::V4(v4)))
        }
    }
}

/// How often the log says how many connections were turned away, and who held the places.
const TURNED_AWAY_EVERY: Duration = Duration::from_secs(60);

/// How long a connection may wait before a full server closes it for a new one.
const MAKE_ROOM_AFTER: Duration = Duration::from_secs(2);

#[cfg(test)]
thread_local! {
    /// Run by [`Shared::make_room`] right after it closes a socket: a test's stand-in for the
    /// worker the close wakes.
    static AFTER_CLOSE: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn after_close() {
    if let Some(worker) = AFTER_CLOSE.take() {
        worker();
    }
}

#[cfg(not(test))]
fn after_close() {}

/// A network connection not admitted as a player yet ([`Shared::admitted`]).
struct Waiting {
    pending: Arc<Pending>,
    since: Instant,
    stream: TcpStream,
}

/// A network connection's time before play: its place among its public address's waiting ones
/// ([`BEFORE_PLAY_PER_ADDRESS`]), given back at a verified login, at play or at its end, and its
/// outcome ([`flood::Outcome`]), counted once.
struct Pending {
    id: u64,
    ip: IpAddr,
    reserved: AtomicBool,
    open: AtomicBool,
    /// It sent a byte.
    first_byte: AtomicBool,
}

/// Held by a connection's worker: an exit that recorded no outcome (a panic) is counted as
/// other, so the minute's counts and the waiting gauge stay right.
struct Unrecorded(Arc<Shared>, Arc<Pending>);
impl Drop for Unrecorded {
    fn drop(&mut self) {
        self.0.close_before_play(&self.1, flood::Outcome::Other);
    }
}

/// An accepted connection, uncounted once its thread ends (or couldn't start). Its address is
/// the counting key its place was taken under ([`address_key`]), so giving it back finds the
/// same entry the count added.
struct Counted(Arc<Shared>, IpAddr, u64, Arc<Pending>);
impl Drop for Counted {
    fn drop(&mut self) {
        self.0.give_back(&self.3);
        self.0
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| w.pending.id != self.2);
        let mut by = self.0.by_address.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = by.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                by.remove(&self.1);
            }
        }
        self.0.connections.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Shared {
    /// Counts a connection from `ip` under its counting key ([`address_key`]: an IPv6 /64 is
    /// one address), or None when that key holds its own most (in all, or waiting), or the
    /// server its most and no connection that waits could be closed to make room
    /// ([`Shared::make_room`]).
    fn count(self: &Arc<Self>, ip: IpAddr) -> Option<Counted> {
        let most = self.max_players().saturating_add(SPARE_CONNECTIONS);
        let public = !shared_address(ip);
        let key = address_key(ip);
        let here = |by: &HashMap<IpAddr, usize>| by.get(&key).copied().unwrap_or(0);
        let by = self.by_address.lock().unwrap_or_else(|e| e.into_inner());
        if here(&by) >= PER_ADDRESS && public {
            drop(by);
            self.ended_before_play(flood::Outcome::PerAddressRefused, false, false);
            return None;
        }
        // make_room logs, which reads by_address: never call it holding that lock.
        drop(by);
        let reserved = |r: &HashMap<IpAddr, usize>| r.get(&key).copied().unwrap_or(0);
        if public
            && reserved(&self.reserved.lock().unwrap_or_else(|e| e.into_inner()))
                >= BEFORE_PLAY_PER_ADDRESS
        {
            self.ended_before_play(flood::Outcome::CapRefused, false, false);
            return None;
        }
        if self.connections.load(Ordering::Acquire) >= most && !self.make_room() {
            self.ended_before_play(flood::Outcome::FullRefused, false, false);
            return None;
        }
        let mut by = self.by_address.lock().unwrap_or_else(|e| e.into_inner());
        let n = here(&by) + 1;
        by.insert(key, n);
        drop(by);
        if public {
            let mut r = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
            let n = reserved(&r) + 1;
            r.insert(key, n);
        }
        self.tally
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .opened();
        self.connections.fetch_add(1, Ordering::AcqRel);
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed);
        let pending = Arc::new(Pending {
            id,
            ip,
            reserved: AtomicBool::new(public),
            open: AtomicBool::new(true),
            first_byte: AtomicBool::new(false),
        });
        Some(Counted(self.clone(), key, id, pending))
    }

    /// Notes `stream`, counted as `counted`, as waiting until its login is admitted.
    fn wait(&self, counted: &Counted, stream: &TcpStream) {
        if let Ok(stream) = stream.try_clone() {
            let w = Waiting {
                pending: counted.3.clone(),
                since: Instant::now(),
                stream,
            };
            self.waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(w);
        }
    }

    /// Gives back `pending`'s place among its address's waiting connections, once.
    fn give_back(&self, pending: &Pending) {
        if !pending.reserved.swap(false, Ordering::AcqRel) {
            return;
        }
        // The key the place was taken under in [`Self::count`]. `pending.ip` itself stays the
        // connection's address, the one [`shared_address`] judges.
        let key = address_key(pending.ip);
        let mut r = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = r.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                r.remove(&key);
            }
        }
    }

    /// `counted`'s session verified: the player no longer takes a place among its address's
    /// waiting connections while it configures (a resource pack may take minutes).
    fn verified(&self, counted: &Counted) {
        self.give_back(&counted.3);
    }

    /// `counted`'s login is being admitted ([`Shared::try_admit_counted`], which holds the player
    /// list): it leaves the waiting list, so it holds a player's place through configuration and
    /// play and a full server no longer closes it. False when [`Self::make_room`] closed it
    /// already: that claims it under the same lock. Its time before play still ends only at play
    /// ([`Self::reached_play`]).
    fn leave_waiting(&self, counted: &Counted) -> bool {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if !counted.3.open.load(Ordering::Acquire) {
            return false;
        }
        waiting.retain(|w| w.pending.id != counted.2);
        true
    }

    /// `pending`'s player was handed to the game: its time before play ends. A minute's report
    /// that came due is the caller's to write, once the socket is posted.
    #[must_use]
    fn reached_play(&self, pending: &Pending) -> Option<flood::Report> {
        self.give_back(pending);
        self.claim_before_play(pending, flood::Outcome::ReachedPlay)
    }

    /// `pending`'s time before play ended with `outcome`, unless it already had: counted once.
    fn close_before_play(&self, pending: &Pending, outcome: flood::Outcome) {
        if let Some(report) = self.claim_before_play(pending, outcome) {
            self.write_report(report);
        }
    }

    /// [`Self::close_before_play`], leaving a report that came due to the caller.
    fn claim_before_play(
        &self,
        pending: &Pending,
        outcome: flood::Outcome,
    ) -> Option<flood::Report> {
        if !pending.open.swap(false, Ordering::AcqRel) {
            return None;
        }
        let crossed = outcome == flood::Outcome::Silent && !shared_address(pending.ip) && {
            let mut guard = self.flood.lock().unwrap_or_else(|e| e.into_inner());
            let now = self.clock.now();
            guard.strike(pending.ip, now)
        };
        self.tally_before_play(outcome, true, crossed)
    }

    /// Counts `outcome` and writes the minute's report when it is due.
    fn ended_before_play(&self, outcome: flood::Outcome, place: bool, crossed: bool) {
        if let Some(report) = self.tally_before_play(outcome, place, crossed) {
            self.write_report(report);
        }
    }

    /// Counts `outcome` (`place`: of a connection that held a place; `crossed`: its address
    /// crossed the would-block mark); the minute's report when it is due.
    fn tally_before_play(
        &self,
        outcome: flood::Outcome,
        place: bool,
        crossed: bool,
    ) -> Option<flood::Report> {
        let mut tally = self.tally.lock().unwrap_or_else(|e| e.into_inner());
        tally.closed(outcome, place);
        if crossed {
            tally.crossed();
        }
        tally.due(self.clock.now())
    }

    /// Writes `report`: the counts since the last, and at this moment the open connections
    /// whose first byte wasn't seen and the public addresses by how many connections they have
    /// waiting. No addresses.
    fn write_report(&self, report: flood::Report) {
        let Some(log) = &self.config.log else {
            return;
        };
        let mut waiting = [0; 3];
        for &n in self
            .reserved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            waiting[n.clamp(1, 3) - 1] += 1;
        }
        let silent = self
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|w| {
                w.pending.open.load(Ordering::Acquire)
                    && !w.pending.first_byte.load(Ordering::Acquire)
            })
            .count();
        (log.write)(
            "Server Connection Thread",
            "INFO",
            &report.line(waiting, silent),
        );
    }

    /// The server is full: closes the connection that has waited longest, if for more than
    /// [`MAKE_ROOM_AFTER`] (a login or a server-list ping takes a fraction of that), so that a
    /// crowd of sockets that never finish can't keep players out. Its thread ends at once. A
    /// connection admitted as a player (configuring or in the game) is never closed.
    fn make_room(&self) -> bool {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        let Some(oldest) = waiting
            .first()
            .filter(|w| w.since.elapsed() > MAKE_ROOM_AFTER)
        else {
            return false;
        };
        // Claimed before the close wakes its worker, which then finds it counted. Its place
        // among its address's waiting ones is given back at once: the socket is gone, though
        // its worker may still wait for the session check, and a retry must not wait for it.
        let claimed = oldest.pending.open.swap(false, Ordering::AcqRel);
        let outcome = if oldest.pending.first_byte.load(Ordering::Acquire) {
            flood::Outcome::Evicted
        } else {
            flood::Outcome::EvictedSilent
        };
        let _ = oldest.stream.shutdown(std::net::Shutdown::Both);
        after_close();
        let pending = waiting.remove(0).pending;
        drop(waiting);
        self.give_back(&pending);
        if claimed {
            self.ended_before_play(outcome, true, false);
        }
        self.turned_away();
        true
    }

    /// A connection was turned away: once a minute the log says how many, how many places were
    /// taken and by which addresses most.
    fn turned_away(&self) {
        let mut away = self.turned_away.lock().unwrap_or_else(|e| e.into_inner());
        away.0 += 1;
        let now = Instant::now();
        if away.1.is_some_and(|last| now < last + TURNED_AWAY_EVERY) {
            return;
        }
        let count = std::mem::take(&mut away.0);
        away.1 = Some(now);
        drop(away);
        let Some(log) = &self.config.log else {
            return;
        };
        let most = self.max_players().saturating_add(SPARE_CONNECTIONS);
        let not_admitted = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).len();
        let closing = self.closing.load(Ordering::Acquire);
        let mut held: Vec<(IpAddr, usize)> = self
            .by_address
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(&ip, &n)| (ip, n))
            .collect();
        held.sort_by_key(|a| std::cmp::Reverse(a.1));
        let addresses = held.len();
        let top = held
            .iter()
            .take(5)
            .map(|(ip, n)| {
                if log.log_ips {
                    // An IPv6 key is a /64 prefix ([`address_key`]), not one host's address.
                    match ip {
                        IpAddr::V6(_) => format!("{ip}/64 ({n})"),
                        _ => format!("{ip} ({n})"),
                    }
                } else {
                    format!("<ip address withheld> ({n})")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        (log.write)(
            "Server Connection Thread",
            "WARN",
            &format!(
                "Turned away {count} connection(s), or closed one that waited to make room: {} of \
                 {most} places taken ({not_admitted} not yet admitted, {closing} closing), by \
                 {addresses} address(es), most by {top} (at most {PER_ADDRESS} an address)",
                self.connections.load(Ordering::Acquire)
            ),
        );
    }
}

/// No address given (`server-ip` empty, Open to LAN): IPv6 and IPv4 at once, as vanilla's listener
/// (`dual_stack`), or IPv4 alone where that fails for any reason (no IPv6, the option refused). Both failing
/// gives IPv4's error, the one the start reports today. Says once which it got.
fn bind_any(
    port: u16,
    dual_stack: impl FnOnce(u16) -> io::Result<TcpListener>,
) -> io::Result<TcpListener> {
    match dual_stack(port) {
        Ok(listener) => {
            log::info!("[lan] listening on IPv6 and IPv4, port {port}");
            Ok(listener)
        }
        Err(e) => {
            let listener = TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))?;
            log::info!("[lan] listening on IPv4 only, port {port} (IPv6: {e})");
            Ok(listener)
        }
    }
}

/// On the dual-stack listener an IPv4 peer is `::ffff:a.b.c.d`: Java reads it as `a.b.c.d`, and so must the
/// connection caps, the IP bans and the logs.
fn canonical(addr: SocketAddr) -> SocketAddr {
    SocketAddr::new(addr.ip().to_canonical(), addr.port())
}

/// The listener's thread. `connection_accepted` runs on it, so it has the stack a wasm mod's
/// call needs.
fn spawn_accept(run: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    horizon_guest_stack::spawn("horizon-lan-accept".into(), run)
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, stop: &AtomicBool) {
    while !shared.stop.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, addr)) => {
                admit(&shared, stream, canonical(addr));
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
/// Serves an accepted connection on a thread of its own, or closes it at once; the thread's
/// handle, when it started.
fn admit(
    shared: &Arc<Shared>,
    stream: TcpStream,
    addr: SocketAddr,
) -> Option<std::thread::JoinHandle<()>> {
    // A thread a connection, where vanilla's Netty has a few for all: past the players the
    // server takes and [`SPARE_CONNECTIONS`] more (logins, server-list pings), a new one is
    // closed at once, so that a flood of sockets can't use up the threads a container allows
    // and crash the server.
    // `connection_accepted`: the mods may turn a socket away before anything is read from it, or
    // a thread or a place is spent on it.
    if conn::refused_on_accept(addr.ip()) {
        drop(stream);
        return None;
    }
    let Some(counted) = shared.count(addr.ip()) else {
        drop(stream);
        shared.turned_away();
        return None;
    };
    shared.wait(&counted, &stream);
    let pending = counted.3.clone();
    // Configuration payload handlers of wasm mods run on this thread.
    let thread = horizon_guest_stack::spawn("horizon-lan-conn".into(), move || {
        let _unrecorded = Unrecorded(counted.0.clone(), counted.3.clone());
        handle(stream, addr, counted);
    });
    if thread.is_err() {
        shared.close_before_play(&pending, flood::Outcome::Other);
    }
    thread.ok()
}

fn handle(stream: TcpStream, addr: SocketAddr, counted: Counted) {
    let _ = stream.set_nonblocking(false);
    let shared = counted.0.clone();
    let pending = counted.3.clone();
    let result = conn::serve(stream, addr, shared.clone(), counted);
    // Counted once: not again if it played, or a full server closed it to make room.
    shared.close_before_play(&pending, flood::outcome(&result));
    if let Err(e) = result
        && std::env::var_os("HORIZON_NET_DEBUG").is_some()
    {
        let peer = match &shared.config.log {
            Some(log) if !log.log_ips => "<ip address withheld>".to_owned(),
            _ => addr.to_string(),
        };
        log::warn!("[lan] {peer}: {e}");
    }
}

fn probe_loopback() -> bool {
    cfg!(test) || test_loopback()
}

/// HttpUtil.getAvailablePort: a free local port.
pub fn available_port() -> u16 {
    available_port_on(if probe_loopback() {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    })
}

/// HttpUtil.isPortAvailable: whether a listener can bind the port now.
pub fn port_available(port: u16) -> bool {
    if probe_loopback() {
        return TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok();
    }
    wildcard_port_available(port)
}

/// Java's wildcard ServerSocket checks both families. Falling back after
/// a conflict would hide an IPv6 listener.
fn wildcard_port_available(port: u16) -> bool {
    use io::ErrorKind::{AddrInUse, PermissionDenied};
    match probe_wildcard((std::net::Ipv6Addr::UNSPECIFIED, port).into()) {
        Ok(_) => true,
        Err(e) if matches!(e.kind(), AddrInUse | PermissionDenied) => false,
        Err(_) => probe_wildcard((std::net::Ipv4Addr::UNSPECIFIED, port).into()).is_ok(),
    }
}

fn probe_wildcard(address: SocketAddr) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    if address.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    // Winsock permits a plain wildcard bind over an occupied specific address.
    #[cfg(windows)]
    socket.set_exclusive_address(true)?;
    #[cfg(not(windows))]
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(1)?;
    Ok(socket.into())
}

fn parse_lan_port(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|p| *p >= 1024)
}

/// `WorldOptionsScreen.tryParsePort`: a blank box takes a fresh
/// `HttpUtil.getAvailablePort`, a number in range takes itself when
/// `HttpUtil.isPortAvailable` (or it is the port the screen opened
/// sharing), anything else takes nothing.
pub fn valid_port(
    value: &str,
    initial_port: u16,
    available: impl Fn(u16) -> bool,
    fresh: impl Fn() -> u16,
) -> Option<u16> {
    if value.trim().is_empty() {
        return Some(fresh());
    }
    let port = parse_lan_port(value)?;
    (port == initial_port || available(port)).then_some(port)
}

/// `WorldOptionsScreen.tryParsePort`'s error text: an invalid value (not a
/// number in `PORT_LOWER_BOUND..=PORT_HIGHER_BOUND`, `INVALID_PORT`), or a
/// number another process holds (`PORT_UNAVAILABLE`).
pub fn port_error(value: &str, available: impl Fn(u16) -> bool) -> Option<&'static str> {
    if value.trim().is_empty() {
        return None;
    }
    match parse_lan_port(value) {
        None => Some("lanServer.port.invalid"),
        Some(port) if available(port) => None,
        Some(_) => Some("lanServer.port.unavailable"),
    }
}

/// `WorldOptionsScreen.updatePortControlsState`'s `desired`: the port the
/// screen opened sharing when it opened sharing and LAN is now wanted,
/// otherwise empty.
pub fn desired_port_value(lan_wanted: bool, opened_lan: bool, opened_port: u16) -> String {
    if lan_wanted && opened_lan {
        opened_port.to_string()
    } else {
        String::new()
    }
}

fn available_port_on(bind: &str) -> u16 {
    available_port_from(TcpListener::bind((bind, 0)))
}

fn available_port_from(bound: std::io::Result<TcpListener>) -> u16 {
    bound
        .and_then(|l| l.local_addr())
        // HttpUtil.getAvailablePort's fallback when binding port 0 fails.
        .map_or(25564, |a| a.port())
}

/// Same-machine harnesses opt in; real LAN runs keep the normal network interfaces.
pub(super) fn test_loopback() -> bool {
    std::env::var_os("HORIZON_TEST_LOOPBACK").is_some_and(|v| v == "1")
}

#[cfg(test)]
mod tests {
    use horizon_protocol::{
        connection::Connection,
        crypto::offline_uuid,
        packets::{Empty, configuration as cfg, handshake, login, status},
    };

    #[test]
    #[ignore = "daily"]
    fn a_local_server_accepts_only_the_requested_loopback_address() {
        let lan = super::Lan::start_with(
            std::sync::Arc::new(super::data::SyncData::empty()),
            super::NetConfig::loopback(0, "Local test".into(), 1),
        )
        .unwrap();
        let local = std::net::TcpStream::connect(("127.0.0.1", lan.port)).unwrap();
        let other = "127.0.0.2".parse::<std::net::IpAddr>().unwrap();
        assert!(
            std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::new(other, lan.port),
                std::time::Duration::from_millis(500),
            )
            .is_err()
        );
        drop(local);
    }

    /// `HttpUtil.getAvailablePort`: when binding port 0 fails the fallback is
    /// 25564, not the server's usual 25565; a successful bind returns the
    /// bound port itself.
    #[test]
    #[ignore = "daily"]
    fn a_failed_port_bind_falls_back_to_25564() {
        assert_eq!(super::available_port_on("256.256.256.256"), 25564);
        assert_eq!(
            super::available_port_from(Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "controlled bind failure",
            ))),
            25564,
        );
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let expected = listener.local_addr().unwrap().port();
        assert_ne!(expected, 0);
        assert_eq!(super::available_port_from(Ok(listener)), expected);
    }

    /// `HttpUtil.isPortAvailable`: a port a listener holds is unavailable,
    /// and free again once the listener drops.
    #[test]
    #[ignore = "daily"]
    fn a_held_port_is_unavailable_and_a_freed_port_available() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!super::port_available(port));
        assert!(!super::wildcard_port_available(port));
        drop(listener);
        assert!(super::port_available(port));
        assert!(super::wildcard_port_available(port));
        if let Ok(ipv6) = TcpListener::bind("[::1]:0") {
            assert!(!super::wildcard_port_available(
                ipv6.local_addr().unwrap().port()
            ));
        }
    }

    use super::conn::MEMORY_ADDRESS;
    use super::*;
    use std::io::Read;

    #[test]
    #[ignore = "daily"]
    fn actor_ids_never_wrap() {
        let config = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "ids".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        lan.shared.next.store(u32::MAX - 1, Ordering::Relaxed);
        assert_eq!(lan.shared.next_id(), Some(u32::MAX - 1));
        assert_eq!(lan.shared.next_id(), None);
        assert_eq!(lan.shared.next_id(), None);
    }

    /// Sockets that never say a word each hold a connection thread until their read times out: past
    /// the player limit and [`SPARE_CONNECTIONS`], a new one is closed at once instead of taking one
    /// more thread, and the room comes back as they go.
    #[test]
    #[ignore = "daily"]
    fn a_flood_of_silent_sockets_is_turned_away() {
        let config = NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "Flood".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let address = (std::net::Ipv4Addr::LOCALHOST, lan.port);
        let most = 1 + SPARE_CONNECTIONS;
        let held: Vec<TcpStream> = (0..most)
            .map(|_| TcpStream::connect(address).unwrap())
            .collect();
        let deadline = Instant::now() + Duration::from_secs(10);
        while lan.shared.connections.load(Ordering::Acquire) < most {
            assert!(
                Instant::now() < deadline,
                "the held sockets were not all accepted"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut late = TcpStream::connect(address).unwrap();
        late.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut byte = [0u8; 1];
        assert!(
            match late.read(&mut byte) {
                Ok(n) => n == 0,
                Err(e) => !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
            },
            "the socket past the limit should be closed"
        );
        assert_eq!(lan.shared.connections.load(Ordering::Acquire), most);
        drop(held);
        while lan.shared.connections.load(Ordering::Acquire) > 0 {
            assert!(
                Instant::now() < deadline,
                "the closed sockets' threads did not end"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A mod hears every accepted socket's IP before a byte is read: a refused one is closed with
    /// no reply and holds no place, the next one is served.
    #[test]
    fn a_refused_connection_is_closed_without_a_reply() {
        use mod_api::{Flow, Hooks, ModEntry};

        crate::native_client_hooks::test_hooks::install();

        type Seen = Arc<std::sync::Mutex<Vec<(String, bool)>>>;
        struct First(Seen);
        #[mod_api::__subscriptions]
        impl Hooks for First {
            fn connection_accepted(
                &self,
                event: &mut mod_api::ConnectionAcceptedEvent<'_>,
            ) -> Flow {
                let mut seen = self.0.lock().unwrap();
                // A wasm listener's call is refused on a thread without the guest stack.
                let guest_stack = horizon_guest_stack::check_current().is_ok();
                seen.push((event.address.to_owned(), guest_stack));
                if seen.len() == 1 {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }

        let lan = Lan::start_with(
            Arc::new(data::SyncData::empty()),
            NetConfig {
                announce: false,
                listen: false,
                ..NetConfig::loopback(0, "Accept".into(), 8)
            },
        )
        .unwrap();
        let listener = Lan::bind(Some(std::net::Ipv4Addr::LOCALHOST.into()), 0).unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Seen::default();
        let mods: mod_platform::Mods =
            vec![ModEntry::new("first", Box::new(First(seen.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            let stop = Arc::new(AtomicBool::new(false));
            let (shared, stopped) = (lan.shared.clone(), stop.clone());
            // Move the bound listener as in listen_on. A clone can block in accept on Windows.
            let accept = mod_platform::testing::inherit_mods(move |_: &()| {
                accept_loop(listener, shared, &stopped);
            });
            let worker = spawn_accept(move || accept(&())).unwrap();
            // The legacy ping's one byte, which an accepted connection answers.
            let ping = || {
                let mut socket = TcpStream::connect(address).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let _ = std::io::Write::write_all(&mut socket, &[0xFE]);
                let mut reply = Vec::new();
                let _ = socket.read_to_end(&mut reply);
                reply
            };
            assert_eq!(ping(), Vec::<u8>::new(), "refused: closed without a reply");
            assert_eq!(ping().first(), Some(&0xFF), "the next one is answered");
            stop.store(true, Ordering::Relaxed);
            worker.join().unwrap();
        });
        let heard = ("127.0.0.1".to_owned(), true);
        assert_eq!(*seen.lock().unwrap(), vec![heard.clone(), heard]);
    }

    /// Once a stop waits for a proxy, no login takes a place, an op's neither.
    #[test]
    fn a_server_that_refuses_logins_takes_no_one_in() {
        let config = NetConfig {
            announce: false,
            listen: false,
            bypasses_limit: Some(Arc::new(|_| true)),
            ..NetConfig::loopback(0, "Stopping".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
        lan.shared.mark_joined(1);
        lan.shared.mark_joined(1);
        lan.shared.refuse_logins();
        assert_eq!(
            lan.shared.try_admit(MEMORY_ADDRESS, 2, "Late"),
            Some(translatable("multiplayer.disconnect.server_shutdown", &[]))
        );
        assert_eq!(lan.shared.online(), 1);
    }

    /// Two logins waiting for one profile's old session to go: when it goes, one of them takes
    /// the place and the other waits on, until that one goes too.
    #[test]
    fn two_logins_as_one_profile_never_both_hold_a_place() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Twice".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = lan.shared.clone();
        assert!(shared.try_admit(MEMORY_ADDRESS, 7, "Twin").is_none());
        // The old session is playing, so a duplicate login kicks it and waits (vanilla's
        // login stage); a merely configuring holder would refuse them instead.
        shared.mark_playing(7);
        let (done, finished) = std::sync::mpsc::channel();
        for _ in 0..2 {
            let (shared, done) = (shared.clone(), done.clone());
            std::thread::spawn(move || done.send(shared.try_admit(MEMORY_ADDRESS, 7, "Twin")));
        }
        // Each asks the server to kick the old session, then waits for it to go.
        for _ in 0..2 {
            let kick = lan
                .events
                .recv_timeout_owned(Duration::from_secs(5))
                .unwrap();
            assert!(matches!(kick.into_parts().0, NetEvent::Duplicate(7)));
        }
        shared.release(7);
        let first = finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first, None);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(shared.online(), 1, "one place for the profile");
        assert!(finished.try_recv().is_err(), "the other login still waits");
        shared.release(7);
        let second = finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(second, None);
        assert_eq!(shared.online(), 1);
    }

    /// Logins as one profile at the same moment, with no old session to wait for: one place each.
    /// Checking for the profile and taking its place under two locks let several in at once.
    #[test]
    fn simultaneous_logins_as_one_profile_take_one_place() {
        const PROFILES: u128 = 64;
        const EACH: usize = 4;
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Burst".into(), 1000)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let start = Arc::new(std::sync::Barrier::new(PROFILES as usize * EACH));
        let (done, admitted) = std::sync::mpsc::channel();
        for uuid in 1..=PROFILES {
            for _ in 0..EACH {
                let (shared, start, done) = (lan.shared.clone(), start.clone(), done.clone());
                // The losers are refused as duplicates of the configuring winner at once.
                std::thread::spawn(move || {
                    start.wait();
                    if shared.try_admit(MEMORY_ADDRESS, uuid, "Burst").is_none() {
                        let _ = done.send(uuid);
                    }
                });
            }
        }
        drop(done);
        let mut places = std::collections::HashMap::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while places.len() < PROFILES as usize && Instant::now() < deadline {
            if let Ok(uuid) = admitted.recv_timeout(Duration::from_millis(100)) {
                *places.entry(uuid).or_insert(0) += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
        while let Ok(uuid) = admitted.try_recv() {
            *places.entry(uuid).or_insert(0) += 1;
        }
        assert_eq!(places.len(), PROFILES as usize, "every profile got in");
        let twice: Vec<_> = places.iter().filter(|(_, n)| **n > 1).collect();
        assert!(
            twice.is_empty(),
            "profiles admitted more than once: {twice:?}"
        );
        assert_eq!(lan.shared.online(), PROFILES as usize);
    }

    /// `IntegratedPlayerList.canPlayerLogin`: a login whose name is the
    /// singleplayer owner's (`IntegratedServer.isSingleplayerOwner`, ignoring
    /// case) is refused with `multiplayer.disconnect.name_taken` while a player
    /// of that name is online. The owner's own first login, and any other name,
    /// get in; a server with no owner profile (a dedicated one) has no such rule.
    #[test]
    fn a_login_with_the_owners_name_is_refused_while_the_owner_is_online() {
        let owned = NetConfig {
            announce: false,
            listen: false,
            singleplayer_profile: Some(("Owner".to_owned(), 1)),
            ..NetConfig::loopback(0, "Owned".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), owned).unwrap();
        let taken = Some(translatable("multiplayer.disconnect.name_taken", &[]));
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner").is_none());
        lan.shared.mark_joined(1);
        lan.shared.mark_joined(1);
        assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER"), taken);
        assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner"), taken);
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 3, "Guest").is_none());
        lan.shared.mark_joined(3);
        lan.shared.mark_joined(3);
        assert_eq!(lan.shared.online(), 2);

        let dedicated = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Dedicated".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), dedicated).unwrap();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner").is_none());
        lan.shared.mark_joined(1);
        lan.shared.mark_joined(1);
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER").is_none());
        lan.shared.mark_joined(2);
        lan.shared.mark_joined(2);
    }

    /// Logins run on their own threads, and vanilla lets one profile in once
    /// (`ServerConfigurationPacketListenerImpl.handleConfigurationFinished` checks
    /// `getPlayer(profile.id())` just before the player spawns): logins of one profile that
    /// arrive together admit exactly one of them, never two at a time (or both would load
    /// the same saved inventory), and the rest are refused as duplicates at once. No kick is
    /// queued against the admitted login: with no session playing yet there is nobody for a
    /// `Duplicate` to kick, and the hub would disconnect the winner once it reached play.
    #[test]
    fn logins_of_one_profile_take_its_place_one_at_a_time() {
        const LOGINS: usize = 8;
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "One profile".into(), 64)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let refused = Some(translatable("multiplayer.disconnect.duplicate_login", &[]));
        for _ in 0..10 {
            let start = Arc::new(std::sync::Barrier::new(LOGINS));
            let logins: Vec<_> = (0..LOGINS)
                .map(|_| {
                    let (shared, start) = (lan.shared.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        let admitted = shared.try_admit(MEMORY_ADDRESS, 7, "Player");
                        (admitted, shared.online())
                    })
                })
                .collect();
            let results: Vec<_> = logins
                .into_iter()
                .map(|login| login.join().unwrap())
                .collect();
            assert_eq!(
                results
                    .iter()
                    .filter(|(admitted, _)| admitted.is_none())
                    .count(),
                1,
                "two logins of one profile were in at once: {results:?}"
            );
            for (admitted, places) in &results {
                assert_eq!(*places, 1, "one place for the profile");
                if admitted.is_some() {
                    assert_eq!(*admitted, refused);
                }
            }
            while let Ok(receipt) = lan.events.try_recv_owned() {
                assert!(
                    !matches!(receipt.into_parts().0, NetEvent::Duplicate(7)),
                    "a concurrent login queued a kick against the admitted one"
                );
            }
            lan.shared.release(7);
        }
    }

    #[test]
    fn hide_online_players_updates_status_response() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Status".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
        lan.shared.mark_joined(1);
        lan.shared.mark_joined(1);
        assert!(lan.shared.status_json().contains("\"sample\""));
        lan.shared.set_hide_online_players(true);
        // Inside the cache window the built status still lists the player;
        // past it the next ping rebuilds without the sample.
        assert!(lan.shared.status_json().contains("\"sample\""));
        lan.shared.clock.advance(STATUS_EXPIRE);
        let hidden = lan.shared.status_json();
        assert!(!hidden.contains("\"sample\""));
        assert!(!hidden.contains("Player"));
    }

    /// No `server-ip`: vanilla's listener (Java's `ServerSocketChannel` on no address) takes IPv6 and IPv4
    /// players, and an IPv4 peer reads as its IPv4 address, not `::ffff:`.
    #[test]
    fn with_no_address_both_ipv4_and_ipv6_players_get_in() {
        let listener = Lan::bind(None, 0).unwrap();
        listener.set_nonblocking(false).unwrap();
        let port = listener.local_addr().unwrap().port();
        let _v4 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (_, peer) = listener.accept().unwrap();
        assert_eq!(super::canonical(peer).ip().to_string(), "127.0.0.1");
        // The listener is IPv4 only where the test loopback is set (the CI data run) or the dual-stack
        // socket could not be made, and an IPv6 peer is then refused as it should be.
        if listener.local_addr().unwrap().is_ipv4() || TcpListener::bind("[::1]:0").is_err() {
            eprintln!("skipped: no dual-stack listener or IPv6 loopback");
            return;
        }
        let _v6 = TcpStream::connect(("::1", port)).expect("an IPv6 player gets in");
        let (_, peer) = listener.accept().unwrap();
        assert_eq!(super::canonical(peer).ip().to_string(), "::1");
    }

    /// Where the dual-stack listener can't be made (no IPv6, the option refused), IPv4 alone; where IPv4
    /// fails too, its error is the one reported (the start's "FAILED TO BIND TO PORT!").
    #[test]
    fn a_failed_dual_stack_listener_falls_back_to_ipv4() {
        let refused = |_| Err(io::Error::new(io::ErrorKind::Unsupported, "no IPv6"));
        let listener = super::bind_any(0, refused).unwrap();
        let address = listener.local_addr().unwrap();
        assert!(address.is_ipv4(), "{address}");
        let port = address.port();
        let err = super::bind_any(port, refused).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse, "{err}");
    }

    fn status_lan() -> Lan {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Status".into(), 8)
        };
        Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap()
    }

    /// With no mod listening, a status request is answered at once with vanilla's answer.
    #[test]
    fn a_status_request_without_a_listener_is_not_put_to_the_game() {
        let lan = status_lan();
        assert_eq!(
            lan.shared
                .status_for(775, 775, None, "play.example.org")
                .unwrap(),
            r#"{"description":"Status","players":{"max":8,"online":0},"version":{"name":"26.4.1","protocol":775}}"#
        );
        assert!(lan.shared.take_status_asks().is_empty());
    }

    /// `MinecraftServer` caches the built status for
    /// `STATUS_EXPIRE_TIME_NANOS`: inside the window a ping repeats the
    /// answer as built (sample, motd and counts), and the first ping past
    /// it rebuilds from the world as it now is.
    #[test]
    fn a_built_status_is_reused_inside_the_expiry_window() {
        let lan = status_lan();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Player").is_none());
        lan.shared.mark_joined(1);
        lan.shared.mark_joined(1);
        let built = lan.shared.status_json();
        assert!(built.contains("Player"), "{built}");
        assert!(built.contains(r#""online":1"#), "{built}");
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "Second").is_none());
        lan.shared.mark_joined(2);
        lan.shared.mark_joined(2);
        lan.shared.set_motd("Changed".into());
        assert_eq!(lan.shared.status_json(), built);
        lan.shared.clock.advance(STATUS_EXPIRE);
        let rebuilt = lan.shared.status_json();
        assert!(rebuilt.contains("Changed"), "{rebuilt}");
        assert!(rebuilt.contains(r#""online":2"#), "{rebuilt}");
    }

    /// A mod hides a player in the join hooks: until those ran, a ping knows nothing of them.
    #[test]
    fn a_player_still_logging_in_is_in_no_status_answer() {
        let lan = status_lan();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 7, "Staff").is_none());
        let parts = lan.shared.status_parts();
        assert_eq!((parts.online, parts.sample), (0, vec![]));
        assert_eq!(lan.shared.online(), 1, "counted against the limit");
        lan.shared.mark_joined(7);
        lan.shared.clock.advance(STATUS_EXPIRE);
        assert_eq!(lan.shared.status_parts().online, 1);
    }

    #[test]
    fn a_status_answer_neither_counts_nor_names_a_hidden_player() {
        let lan = status_lan();
        let address = "127.0.0.1:1".parse().unwrap();
        assert!(lan.shared.try_admit(address, 7, "Staff").is_none());
        lan.shared.mark_joined(7);
        assert!(lan.shared.try_admit(address, 8, "Guest").is_none());
        lan.shared.mark_joined(8);
        assert_eq!(lan.shared.status_parts().online, 2);
        // The cached answer goes with the hide.
        lan.shared.change_names(1, 7, |n| {
            n.hidden.insert(7, hub::Hub::NODE_HIDDEN);
        });
        let parts = lan.shared.status_parts();
        assert_eq!(parts.online, 1);
        assert_eq!(parts.sample, vec![("Guest".to_owned(), 8)]);
        assert_eq!(lan.shared.online(), 2, "still counted against the limit");
    }

    /// The game answers a waiting request: what it writes into the parts is what goes out,
    /// and the ask carries the protocol and the host the client typed.
    #[test]
    fn the_game_changes_a_waiting_status_answer() {
        use crate::server::json::Json;
        let lan = status_lan();
        lan.shared.set_status_hook(true);
        let shared = lan.shared.clone();
        let asker = std::thread::spawn(move || shared.status_for(5, 775, None, "mc.example.org"));
        let ask = loop {
            if let Some(ask) = lan.shared.take_status_asks().pop() {
                break ask;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            (ask.protocol, ask.virtual_host.as_str()),
            (5, "mc.example.org")
        );
        let mut parts = ask.parts.clone();
        assert_eq!(parts.online, 0);
        parts.description = Json::String("Hello".into());
        parts.online = 3;
        parts.max_players = 100;
        parts.sample = vec![("Alice".into(), 0x1234_5678_9abc_def0_1234_5678_9abc_def0)];
        ask.reply.send(Some(parts)).unwrap();
        assert_eq!(
            asker.join().unwrap().unwrap(),
            r#"{"description":"Hello","players":{"max":100,"online":3,"sample":[{"id":"12345678-9abc-def0-1234-56789abcdef0","name":"Alice"}]},"version":{"name":"26.4.1","protocol":775}}"#
        );
    }

    /// `hide_players` leaves the players part out, and a canceled ask is no answer at all.
    #[test]
    fn hidden_players_have_no_players_part_and_a_cancel_sends_nothing() {
        let lan = status_lan();
        let mut parts = lan.shared.status_parts();
        parts.hide_players = true;
        assert_eq!(
            lan.shared.render_status(&parts, 775),
            r#"{"description":"Status","version":{"name":"26.4.1","protocol":775}}"#
        );
        lan.shared.set_status_hook(true);
        let shared = lan.shared.clone();
        let asker = std::thread::spawn(move || shared.status_for(775, 775, None, ""));
        loop {
            if let Some(ask) = lan.shared.take_status_asks().pop() {
                ask.reply.send(None).unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(asker.join().unwrap(), None);
    }

    /// An answer longer than a client reads is replaced by the plain one, and a game that does
    /// not answer in time leaves the plain answer too.
    #[test]
    fn a_status_answer_too_long_or_too_late_is_the_plain_one() {
        use crate::server::json::Json;
        let lan = status_lan();
        let plain = lan.shared.render_status(&lan.shared.status_parts(), 775);
        lan.shared.set_status_hook(true);
        let shared = lan.shared.clone();
        let asker = std::thread::spawn(move || shared.status_for(775, 775, None, ""));
        let ask = loop {
            if let Some(ask) = lan.shared.take_status_asks().pop() {
                break ask;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut parts = ask.parts.clone();
        parts.description = Json::String("x".repeat(40_000));
        ask.reply.send(Some(parts)).unwrap();
        assert_eq!(asker.join().unwrap().unwrap(), plain);
        // Nobody answers: the request gives up after its wait.
        assert_eq!(lan.shared.status_for(775, 775, None, "").unwrap(), plain);
        // Past the queue's bound no request waits.
        for _ in 0..MAX_STATUS_ASKS {
            let (reply, _) = std::sync::mpsc::sync_channel(1);
            lan.shared.status_asks.lock().unwrap().push_back(StatusAsk {
                protocol: 775,
                virtual_host: String::new(),
                address: None,
                parts: lan.shared.status_parts(),
                reply,
            });
        }
        let started = std::time::Instant::now();
        assert_eq!(lan.shared.status_for(775, 775, None, "").unwrap(), plain);
        assert!(started.elapsed() < STATUS_HOOK_WAIT);
    }

    /// MinecraftServer.buildPlayerStatus: a player whose client turned off "Allow Server Listings"
    /// is in the sample as ANONYMOUS_PLAYER_PROFILE (the nil uuid, "Anonymous Player"); turned on
    /// again, as itself.
    #[test]
    fn a_player_who_allows_no_listing_is_an_anonymous_player_in_the_status_sample() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Status".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let uuid = 0x1234_5678_9abc_def0_1234_5678_9abc_def0;
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, uuid, "Shy").is_none());
        lan.shared.mark_joined(uuid);
        lan.shared.mark_joined(uuid);
        lan.shared.set_listed(uuid, false);
        let status = lan.shared.status_json();
        assert!(
            status.contains(
                r#""sample":[{"id":"00000000-0000-0000-0000-000000000000","name":"Anonymous Player"}]"#
            ),
            "{status}"
        );
        assert!(!status.contains("Shy"), "{status}");
        assert!(!status.contains("12345678-9abc-def0"), "{status}");
        assert!(status.contains(r#""online":1"#), "{status}");
        lan.shared.set_listed(uuid, true);
        // The listing change reaches the answer only once the cache expires.
        lan.shared.clock.advance(STATUS_EXPIRE);
        let status = lan.shared.status_json();
        assert!(
            status.contains(
                r#""sample":[{"id":"12345678-9abc-def0-1234-56789abcdef0","name":"Shy"}]"#
            ),
            "{status}"
        );
    }

    /// One public address takes at most [`PER_ADDRESS`] places, its own coming back as they end;
    /// another address, or a local one (a proxy hands everyone over from it), still gets one.
    #[test]
    fn one_address_takes_at_most_its_share() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Share".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        // Verified logins: past the address's waiting ones (BEFORE_PLAY_PER_ADDRESS).
        let mut one: Vec<Counted> = (0..PER_ADDRESS)
            .map(|_| {
                let counted = lan.shared.count(ip("203.0.113.7")).unwrap();
                lan.shared.verified(&counted);
                counted
            })
            .collect();
        assert!(lan.shared.count(ip("203.0.113.7")).is_none());
        assert!(lan.shared.count(ip("198.51.100.2")).is_some());
        let local: Vec<Counted> = (0..PER_ADDRESS + 5)
            .map(|_| lan.shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        assert!(lan.shared.count(ip("172.17.0.1")).is_some());
        one.pop();
        assert!(lan.shared.count(ip("203.0.113.7")).is_some());
        drop((one, local));
        assert!(lan.shared.by_address.lock().unwrap().is_empty());
        assert_eq!(lan.shared.connections.load(Ordering::Acquire), 0);
    }

    /// IPv6 addresses rotated inside one /64 share both caps, as the proxy counts them: three
    /// waiting from one /64 refuse a fourth from another address of it, a verified login frees
    /// the waiting place, and the /64's tenth connection is its most in all. A mapped IPv4
    /// address counts as the IPv4 address, a loopback IPv6 address has no share, and every
    /// place given back leaves both maps empty.
    #[test]
    fn ipv6_addresses_of_one_slash_64_share_their_places() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Share64".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let host = |n: usize| ip(&format!("2001:db8:1:2::{n:x}"));
        let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|n| shared.count(host(n)).unwrap())
            .collect();
        assert!(
            shared.count(host(0xffff)).is_none(),
            "a fourth waiting in the /64"
        );
        shared.verified(&held[0]);
        let retry = shared
            .count(host(0xfffe))
            .expect("given back by the verified login");
        assert!(shared.count(host(0xfffd)).is_none());
        shared.verified(&retry);
        // The rest of the /64's places in all, each verified so none waits.
        let rest: Vec<Counted> = (0..PER_ADDRESS - BEFORE_PLAY_PER_ADDRESS - 1)
            .map(|n| {
                let counted = shared.count(host(0x100 + n)).unwrap();
                shared.verified(&counted);
                counted
            })
            .collect();
        assert!(
            shared.count(host(0x200)).is_none(),
            "the /64's share in all is full, however many addresses it rotates through"
        );
        assert!(
            shared.count(ip("2001:db8:1:3::1")).is_some(),
            "another /64 has its own"
        );
        // A mapped IPv4 address is the IPv4 address, in the dual-stack listener's form too.
        let mapped: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| shared.count(ip("::ffff:203.0.113.99")).unwrap())
            .collect();
        assert!(
            shared.count(ip("203.0.113.99")).is_none(),
            "the same address"
        );
        assert!(shared.count(ip("203.0.113.100")).is_some());
        // Loopback IPv6 has no share, judged on the address itself, not its /64 key.
        let loopback: Vec<Counted> = (0..PER_ADDRESS + 2)
            .map(|_| shared.count(ip("::1")).unwrap())
            .collect();
        // One place of the /64 coming back lets one more of it in, from any of its addresses.
        held.pop();
        let back = shared
            .count(host(0x201))
            .expect("given back as its holder ended");
        drop((held, rest, retry, mapped, loopback, back));
        assert!(
            shared.by_address.lock().unwrap().is_empty(),
            "no leaked keys"
        );
        assert!(shared.reserved.lock().unwrap().is_empty(), "no leaked keys");
        assert_eq!(shared.connections.load(Ordering::Acquire), 0);
    }

    #[test]
    fn legacy_status_requires_a_listed_connection_id_when_configured() {
        use std::io::Write;

        let config = NetConfig {
            allowed_connection_ids: vec!["panel".into()],
            ..NetConfig::loopback(0, "Allowed".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let timeout = Duration::from_secs(5);
        let address = format!("127.0.0.1:{}", lan.port);
        for request in [&[0xFE][..], &[0xFE, 1]] {
            let mut socket = TcpStream::connect(&address).unwrap();
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.write_all(request).unwrap();
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        }
        for suffix in ["", "?_id=wrong"] {
            assert!(crate::net::ping_legacy(&format!("{address}{suffix}"), timeout).is_err());
        }
        let reply = crate::net::ping_legacy(&format!("panel@{address}"), timeout).unwrap();
        assert_eq!(reply.motd, "Allowed");
    }

    /// status-contact-details: omitted from the status JSON while empty, and
    /// JSON-escaped under `contact` when set.
    #[test]
    fn status_contact_details_omitted_when_empty_and_escaped_when_set() {
        let plain = Lan::start_with(
            Arc::new(data::SyncData::empty()),
            NetConfig::loopback(0, "Plain".into(), 20),
        )
        .unwrap();
        assert!(
            !plain.shared.status_json().contains("\"contact\""),
            "an empty contact stays out of the status JSON"
        );

        let config = NetConfig {
            status_contact_details: "say \"hi\"\nthen bye".into(),
            ..NetConfig::loopback(0, "Contacted".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let json = lan.shared.status_json();
        assert!(
            json.contains("\"contact\":\"say \\\"hi\\\"\\nthen bye\""),
            "contact is escaped into the status JSON: {json}"
        );

        let config = NetConfig {
            status_contact_details: "a".repeat(32_768),
            ..NetConfig::loopback(0, "Huge".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let json = lan.shared.status_json();
        assert!(
            !json.contains("\"contact\""),
            "an oversized contact is omitted"
        );
        assert!(
            json.encode_utf16().count() <= STATUS_ANSWER_LIMIT,
            "the answer stays within the status string limit"
        );
        assert!(
            json.contains("Huge"),
            "the rest of the answer survives: {json}"
        );
    }

    /// enable-legacy-status: off silences only the `0xFE` ping (modern status
    /// still answers); enable-status off silences both.
    #[test]
    fn enable_legacy_status_gates_only_the_legacy_ping() {
        use std::io::Write;

        let timeout = Duration::from_secs(5);
        let legacy_reads_empty = |address: &str| {
            let mut socket = TcpStream::connect(address).unwrap();
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.write_all(&[0xFE, 1]).unwrap();
            socket.shutdown(std::net::Shutdown::Write).unwrap();
            let mut byte = [0];
            socket.read(&mut byte).unwrap()
        };
        let modern_status = |address: &str, port: u16| -> Result<String, String> {
            let mut c = Connection::connect("127.0.0.1", port, timeout)
                .map_err(|error| error.to_string())?;
            c.reader
                .set_read_timeout(Some(timeout))
                .map_err(|error| error.to_string())?;
            c.send(
                &handshake::Serverbound::Intention(handshake::Intention {
                    protocol: horizon_protocol::PROTOCOL_VERSION,
                    host: address.into(),
                    port,
                    intent: handshake::STATUS,
                })
                .encode(),
            )
            .map_err(|error| error.to_string())?;
            c.send(&status::Serverbound::StatusRequest(Empty).encode())
                .map_err(|error| error.to_string())?;
            let (id, payload) = c.recv().map_err(|error| error.to_string())?;
            match status::Clientbound::decode(id, &payload) {
                Ok(status::Clientbound::StatusResponse(response)) => Ok(response.json),
                Ok(other) => Err(format!("unexpected status packet {other:?}")),
                Err(error) => Err(error.to_string()),
            }
        };

        let config = NetConfig {
            enable_legacy_status: false,
            ..NetConfig::loopback(0, "Modern".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let address = format!("127.0.0.1:{}", lan.port);
        assert_eq!(
            legacy_reads_empty(&address),
            0,
            "the legacy ping gets no reply"
        );
        let json = modern_status(&address, lan.port).unwrap();
        assert!(
            json.contains("Modern"),
            "modern status still answers: {json}"
        );

        let config = NetConfig {
            enable_status: false,
            ..NetConfig::loopback(0, "Quiet".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let address = format!("127.0.0.1:{}", lan.port);
        assert_eq!(
            legacy_reads_empty(&address),
            0,
            "the legacy ping gets no reply"
        );
        assert!(
            modern_status(&address, lan.port).is_err(),
            "modern status is silenced too"
        );
    }

    /// allowed-connection-ids gates status and login: a handshake without a matching
    /// `_id` query closes (status) or disconnects (login), while the listed id proceeds.
    #[test]
    fn allowed_connection_ids_gate_status_and_login() {
        let config = NetConfig {
            announce: false,
            listen: false,
            allowed_connection_ids: vec!["panel".into()],
            ..NetConfig::loopback(0, "Allowed".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let connect = |host: &str, intent: i32, ip: &str| {
            let (client, server) = socket_pair();
            let thread =
                admit(shared, server, SocketAddr::new(ip.parse().unwrap(), 25565)).expect("served");
            let mut c = Connection::from_stream(client).unwrap();
            c.reader
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            c.send(
                &handshake::Serverbound::Intention(handshake::Intention {
                    protocol: horizon_protocol::PROTOCOL_VERSION,
                    host: host.into(),
                    port: 25565,
                    intent,
                })
                .encode(),
            )
            .unwrap();
            (c, thread)
        };
        for (n, host) in ["play.example", "play.example?_id=wrong"]
            .into_iter()
            .enumerate()
        {
            let (mut c, thread) =
                connect(host, handshake::STATUS, &format!("203.0.113.{}", 60 + n));
            c.send(&status::Serverbound::StatusRequest(Empty).encode())
                .unwrap();
            assert!(c.recv().is_err(), "status for {host} must not answer");
            drop(c);
            thread.join().unwrap();
        }
        let (mut c, thread) = connect("play.example?_id=panel", handshake::STATUS, "203.0.113.62");
        c.send(&status::Serverbound::StatusRequest(Empty).encode())
            .unwrap();
        let (id, payload) = c.recv().unwrap();
        assert!(matches!(
            status::Clientbound::decode(id, &payload).unwrap(),
            status::Clientbound::StatusResponse(_)
        ));
        drop(c);
        thread.join().unwrap();
        let login_reply = |host: &str, ip: &str| {
            let (mut c, thread) = connect(host, handshake::LOGIN, ip);
            c.send(
                &login::Serverbound::Hello(login::ServerHello {
                    name: "Guest".into(),
                    uuid: horizon_protocol::crypto::offline_uuid("Guest"),
                })
                .encode(),
            )
            .unwrap();
            let reply = loop {
                let (id, payload) = c.recv().unwrap();
                match login::Clientbound::decode(id, &payload).unwrap() {
                    // 26.4 turns compression on with LoginFinished's options, not here.
                    login::Clientbound::SetupCompression(_) => {}
                    other => break other,
                }
            };
            drop(c);
            thread.join().unwrap();
            reply
        };
        let wrong = login_reply("play.example?_id=wrong", "203.0.113.63");
        assert!(
            matches!(wrong, login::Clientbound::Disconnect(_)),
            "wrong _id login: {wrong:?}"
        );
        let allowed = login_reply("play.example?_id=panel", "203.0.113.64");
        assert!(
            matches!(allowed, login::Clientbound::LoginFinished(_)),
            "matching _id login: {allowed:?}"
        );
    }

    fn flood_lan(log_ips: bool) -> (Lan, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let into = lines.clone();
        let config = NetConfig {
            announce: false,
            listen: false,
            log: Some(NetLog {
                write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                lang: Arc::new(Default::default()),
                log_ips,
            }),
            ..NetConfig::loopback(0, "Flood".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        (lan, lines)
    }

    fn start_guest_login(client: TcpStream, name: &str) -> Connection {
        let mut c = Connection::from_stream(client).unwrap();
        c.reader
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        for packet in [
            handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "127.0.0.1".into(),
                port: 0,
                intent: handshake::LOGIN,
            })
            .encode(),
            login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: offline_uuid(name),
            })
            .encode(),
        ] {
            c.send(&packet).unwrap();
        }
        c
    }

    fn finish_guest_login(c: &mut Connection) {
        let mut threshold = None;
        let options = loop {
            let (id, body) = c.recv().unwrap();
            match login::Clientbound::decode(id, &body).unwrap() {
                login::Clientbound::SetupCompression(t) => threshold = Some(t.threshold),
                login::Clientbound::LoginFinished(done) => break done.options,
                other => panic!("unexpected login packet {other:?}"),
            }
        };
        // LoginFinished's options turn compression on around the acknowledgement.
        horizon_protocol::login_client::apply_connection_options(
            c,
            options,
            threshold,
            None,
            &login::Serverbound::LoginAcknowledged(Empty).encode(),
        )
        .unwrap();
    }

    /// A connected pair of sockets: the client's end and the server's.
    fn socket_pair() -> (TcpStream, TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (client, listener.accept().unwrap().0)
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    /// Sends a status handshake and request from `client` and reads the answer.
    fn status_request(client: TcpStream) -> horizon_protocol::connection::Connection {
        let mut c = Connection::from_stream(client).unwrap();
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: horizon_protocol::PROTOCOL_VERSION,
                host: "play.example".into(),
                port: 25565,
                intent: handshake::STATUS,
            })
            .encode(),
        )
        .unwrap();
        c.send(&status::Serverbound::StatusRequest(Empty).encode())
            .unwrap();
        let (id, payload) = c.recv().unwrap();
        assert!(matches!(
            status::Clientbound::decode(id, &payload).unwrap(),
            status::Clientbound::StatusResponse(_)
        ));
        c
    }

    fn counted_outcome(shared: &Shared, outcome: flood::Outcome) -> usize {
        shared.tally.lock().unwrap().count(outcome)
    }

    /// As `conn::play` does: out of the waiting list, then handed to the game.
    fn played(shared: &Shared, counted: &Counted) {
        assert!(shared.leave_waiting(counted));
        if let Some(report) = shared.reached_play(&counted.3) {
            shared.write_report(report);
        }
    }

    /// A refusal past [`BEFORE_PLAY_PER_ADDRESS`] is no strike, and in this build nothing is
    /// refused for strikes: an address that would be blocked still gets in.
    #[test]
    fn a_cap_refusal_is_no_strike_and_strikes_refuse_nothing() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let public = ip("203.0.113.7");
        let held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| shared.count(public).unwrap())
            .collect();
        for _ in 0..20 {
            assert!(shared.count(public).is_none());
        }
        assert_eq!(shared.flood.lock().unwrap().len(), 0, "no strike recorded");
        assert_eq!(counted_outcome(shared, flood::Outcome::CapRefused), 20);
        drop(held);
        for _ in 0..flood::STRIKES * 2 {
            let counted = shared.count(public).unwrap();
            shared.close_before_play(&counted.3, flood::Outcome::Silent);
        }
        assert_eq!(
            shared.flood.lock().unwrap().would_block(shared.clock.now()),
            1
        );
        let (client, server) = socket_pair();
        let thread = admit(shared, server, SocketAddr::new(public, 25565)).expect("served");
        drop(client);
        thread.join().unwrap();
    }

    /// Six joins at once from one public address: three wait, three are refused at once, and a
    /// retry gets in as soon as one of the three verifies its session or plays. A private
    /// address (a proxy hands everyone over from it) waits with as many as it has.
    #[test]
    fn six_joins_from_one_address_and_retries() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let public = ip("203.0.113.8");
        let joins: Vec<Option<Counted>> = (0..6).map(|_| shared.count(public)).collect();
        assert!(joins[..3].iter().all(Option::is_some));
        assert!(joins[3..].iter().all(Option::is_none));
        shared.verified(joins[0].as_ref().unwrap());
        let _retry = shared.count(public).expect("after a verified session");
        assert!(shared.count(public).is_none());
        played(shared, joins[1].as_ref().unwrap());
        let _again = shared.count(public).expect("after one plays");
        assert!(shared.count(public).is_none());
        let _local: Vec<Counted> = (0..PER_ADDRESS + 2)
            .map(|_| shared.count(ip("10.0.0.5")).expect("a private address"))
            .collect();
    }

    /// The place among an address's waiting connections is the connection's own: held without a
    /// socket noted for a full server to close (its clone failed), given back once when it ends.
    #[test]
    fn a_waiting_place_is_given_back_once() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let public = ip("203.0.113.9");
        let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| shared.count(public).unwrap())
            .collect();
        assert!(shared.waiting.lock().unwrap().is_empty());
        assert!(
            shared.count(public).is_none(),
            "held without a noted socket"
        );
        // Verified, then ended: given back once, not twice.
        shared.verified(&held[0]);
        held.remove(0);
        assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&2));
        held.pop();
        assert!(shared.count(public).is_some(), "given back as it ends");
        drop(held);
        assert!(shared.reserved.lock().unwrap().is_empty());
    }

    /// Each connection's time before play is counted once: one a full server closed is not
    /// counted again as its thread ends, one that played not again as it leaves. Only a silent
    /// socket is a strike.
    #[test]
    fn each_outcome_is_counted_once() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let public = ip("203.0.113.10");
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let (_client, server) = socket_pair();
        let evicted = shared.count(public).unwrap();
        shared.wait(&evicted, &server);
        let mut rest: Vec<Counted> = (1..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        let newcomer = shared.count(ip("198.51.100.3")).expect("room made");
        shared.close_before_play(&evicted.3, flood::Outcome::LoginTimeout);
        played(shared, &newcomer);
        shared.close_before_play(&newcomer.3, flood::Outcome::Other);
        rest.drain(..4);
        for outcome in [
            flood::Outcome::LoginTimeout,
            flood::Outcome::ConfigTimeout,
            flood::Outcome::VerifyFailed,
        ] {
            let counted = shared.count(public).unwrap();
            shared.close_before_play(&counted.3, outcome);
        }
        for (outcome, n) in [
            (flood::Outcome::EvictedSilent, 1),
            (flood::Outcome::ReachedPlay, 1),
            (flood::Outcome::LoginTimeout, 1),
            (flood::Outcome::ConfigTimeout, 1),
            (flood::Outcome::VerifyFailed, 1),
            (flood::Outcome::Other, 0),
        ] {
            assert_eq!(counted_outcome(shared, outcome), n, "{outcome:?}");
        }
        assert_eq!(shared.flood.lock().unwrap().strikes(public), 0);
        drop((rest, evicted, newcomer));
    }

    /// The worker of a connection a full server closes wakes as its socket closes and records its
    /// own end: the eviction, claimed before the close, is what is counted.
    #[test]
    fn an_eviction_is_counted_before_its_worker_wakes() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Race".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let _rest: Vec<Counted> = (1..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        let (_client, server) = socket_pair();
        let evicted = shared.count(ip("203.0.113.16")).unwrap();
        shared.wait(&evicted, &server);
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        let (pending, worker) = (evicted.3.clone(), lan.shared.clone());
        // The woken worker, at its earliest: right after the close.
        AFTER_CLOSE.set(Some(Box::new(move || {
            worker.close_before_play(&pending, flood::Outcome::Other);
        })));
        let _newcomer = shared.count(ip("198.51.100.3")).expect("room made");
        assert!(AFTER_CLOSE.take().is_none(), "the worker ran");
        assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
        assert_eq!(counted_outcome(shared, flood::Outcome::Other), 0);
    }

    /// A connection a full server closes gives back its place among its address's waiting ones at
    /// once: a retry from the address gets in while the evicted worker still runs (it may be
    /// inside the session check), and its end gives nothing back twice.
    #[test]
    fn an_eviction_gives_back_its_place_at_once() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let public = ip("203.0.113.17");
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let (_client, server) = socket_pair();
        let mut held: Vec<Counted> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| shared.count(public).unwrap())
            .collect();
        shared.wait(&held[0], &server);
        let mut rest: Vec<Counted> = (BEFORE_PLAY_PER_ADDRESS..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        let newcomer = shared.count(ip("198.51.100.4")).expect("room made");
        assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
        assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&2));
        // The pool has room again; the evicted worker (held[0]) still runs.
        drop(newcomer);
        rest.pop();
        let retry = shared.count(public).expect("a retry gets in");
        assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&3));
        held.remove(0);
        assert_eq!(shared.reserved.lock().unwrap().get(&public), Some(&3));
        drop(retry);
    }

    /// Once a minute, when anything ended before play, one line counts the outcomes (refusals
    /// by limit among them), the peak of waiting connections, and at that moment the open
    /// connections whose first byte wasn't seen, the public addresses by how many they have waiting and
    /// those that crossed the would-block mark in the minute: no address.
    #[test]
    fn the_minute_report_counts_without_addresses() {
        let (lan, lines) = flood_lan(true);
        let shared = &lan.shared;
        let (_client, server) = socket_pair();
        let one = shared.count(ip("203.0.113.20")).unwrap();
        shared.wait(&one, &server);
        let _three: Vec<Counted> = (0..3)
            .map(|_| shared.count(ip("203.0.113.21")).unwrap())
            .collect();
        for _ in 0..flood::STRIKES {
            let counted = shared.count(ip("203.0.113.22")).unwrap();
            shared.close_before_play(&counted.3, flood::Outcome::Silent);
        }
        assert!(shared.count(ip("203.0.113.21")).is_none(), "cap");
        let _ten: Vec<Counted> = (0..PER_ADDRESS)
            .map(|_| {
                let counted = shared.count(ip("203.0.113.23")).unwrap();
                shared.verified(&counted);
                counted
            })
            .collect();
        assert!(shared.count(ip("203.0.113.23")).is_none(), "per address");
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let fill: Vec<Counted> = (shared.connections.load(Ordering::Acquire)..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        assert!(shared.count(ip("203.0.113.24")).is_none(), "full");
        for counted in &fill {
            played(shared, counted);
        }
        drop(fill);
        assert!(lines.lock().unwrap().is_empty(), "within the first minute");
        shared.clock.advance(flood::REPORT_EVERY);
        let player = shared.count(ip("198.51.100.30")).unwrap();
        played(shared, &player);
        shared.clock.advance(flood::REPORT_EVERY);
        let counted = shared.count(ip("203.0.113.22")).unwrap();
        shared.close_before_play(&counted.3, flood::Outcome::Silent);
        assert_eq!(
            *lines.lock().unwrap(),
            [
                "[lan] before play last minute: timeout with first byte not seen 8, login timeout 0, \
                 configuration timeout 0, verification failed 0, verification unavailable 0, \
                 cap refused 1, per-address refused 1, full refused 1, evicted with first byte not \
                 seen 0, evicted after bytes 0, status answered 0, reached play 71, other 0; peak \
                 84 waiting; now 1 with first byte not seen, public addresses waiting with 1/2/3: \
                 1/0/1; 1 address(es) crossed the would-block mark",
                "[lan] before play last minute: timeout with first byte not seen 1, login timeout 0, \
                 configuration timeout 0, verification failed 0, verification unavailable 0, \
                 cap refused 0, per-address refused 0, full refused 0, evicted with first byte not \
                 seen 0, evicted after bytes 0, status answered 0, reached play 0, other 0; peak \
                 15 waiting; now 1 with first byte not seen, public addresses waiting with 1/2/3: \
                 2/0/1; 0 address(es) crossed the would-block mark",
            ]
        );
    }

    /// As on the live server: a fourth connection from one public address while three wait,
    /// through the listener, is refused at once and counted as a cap refusal.
    #[test]
    fn a_cap_refusal_through_the_listener_is_counted() {
        let (lan, lines) = flood_lan(true);
        let public = SocketAddr::new(ip("203.0.113.25"), 40000);
        let held: Vec<_> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| {
                let (client, server) = socket_pair();
                (client, admit(&lan.shared, server, public).expect("served"))
            })
            .collect();
        let (mut client, server) = socket_pair();
        assert!(admit(&lan.shared, server, public).is_none());
        assert_eq!(client.read(&mut [0u8; 1]).unwrap(), 0, "closed at once");
        assert_eq!(counted_outcome(&lan.shared, flood::Outcome::CapRefused), 1);
        assert!(
            lines
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("Turned away 1 connection(s)")),
        );
        for (client, thread) in held {
            drop(client);
            thread.join().unwrap();
        }
    }

    /// An eviction says whether the connection had sent a byte.
    #[test]
    fn an_eviction_says_whether_a_byte_came() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Bytes".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let _rest: Vec<Counted> = (1..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        for byte in [true, false] {
            let (_client, server) = socket_pair();
            let evicted = shared.count(ip("203.0.113.26")).unwrap();
            shared.wait(&evicted, &server);
            evicted.3.first_byte.store(byte, Ordering::Release);
            shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
            let newcomer = shared.count(ip("198.51.100.5")).expect("room made");
            drop((evicted, newcomer));
        }
        assert_eq!(counted_outcome(shared, flood::Outcome::Evicted), 1);
        assert_eq!(counted_outcome(shared, flood::Outcome::EvictedSilent), 1);
    }

    /// A login that leaves the waiting list but fails before the game takes the player (no id,
    /// no outbox, the server closing) didn't reach play: its end counts as it is.
    #[test]
    fn leaving_the_waiting_list_is_not_reaching_play() {
        let (lan, _) = flood_lan(true);
        let shared = &lan.shared;
        let counted = shared.count(ip("203.0.113.28")).unwrap();
        assert!(shared.leave_waiting(&counted));
        shared.close_before_play(&counted.3, flood::Outcome::Other);
        assert_eq!(counted_outcome(shared, flood::Outcome::ReachedPlay), 0);
        assert_eq!(counted_outcome(shared, flood::Outcome::Other), 1);
    }

    /// Reaching play writes no report itself: one that came due is written by `conn::play` once
    /// the socket is posted to the I/O pool.
    #[test]
    fn reaching_play_leaves_the_report_to_its_caller() {
        let (lan, lines) = flood_lan(true);
        let shared = &lan.shared;
        let first = shared.count(ip("203.0.113.29")).unwrap();
        shared.close_before_play(&first.3, flood::Outcome::Other);
        shared.clock.advance(flood::REPORT_EVERY);
        let player = shared.count(ip("198.51.100.31")).unwrap();
        assert!(shared.leave_waiting(&player));
        let report = shared.reached_play(&player.3).expect("a report came due");
        assert!(
            lines.lock().unwrap().is_empty(),
            "before the socket is posted"
        );
        shared.write_report(report);
        assert_eq!(lines.lock().unwrap().len(), 1);
    }

    /// A worker that panics before recording how its connection ended is still counted, and
    /// gives back its place in the waiting gauge.
    #[test]
    fn a_worker_that_panics_is_counted() {
        let (lan, _) = flood_lan(true);
        let counted = lan.shared.count(ip("203.0.113.27")).unwrap();
        assert_eq!(lan.shared.tally.lock().unwrap().places(), 1);
        let worker = std::thread::spawn(move || {
            let _unrecorded = Unrecorded(counted.0.clone(), counted.3.clone());
            let _counted = counted;
            panic!("a worker panics");
        });
        assert!(worker.join().is_err());
        assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Other), 1);
        assert_eq!(lan.shared.tally.lock().unwrap().places(), 0);
        assert!(lan.shared.reserved.lock().unwrap().is_empty());
    }

    /// Server-list pings, however many, are answered and never strikes.
    #[test]
    fn twenty_status_pings_in_a_minute_are_answered() {
        let (lan, _) = flood_lan(true);
        let public = SocketAddr::new(ip("203.0.113.11"), 40000);
        for n in 0..20 {
            let (client, server) = socket_pair();
            let thread = admit(&lan.shared, server, public).expect("a ping is served");
            let mut c = status_request(client);
            // Half ping, half leave once the list has its entry.
            if n % 2 == 0 {
                c.send(&status::Serverbound::PingRequest(status::Ping { time: n }).encode())
                    .unwrap();
                c.recv().unwrap();
            }
            drop(c);
            thread.join().unwrap();
        }
        assert_eq!(
            counted_outcome(&lan.shared, flood::Outcome::StatusAnswered),
            20
        );
        assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 0);
    }

    /// A pinger that read its answer and then idles until the timeout closes it counts as
    /// answered, not as a timeout.
    #[test]
    #[ignore = "daily"]
    fn a_status_answer_then_silence_counts_as_answered() {
        let (lan, _) = flood_lan(true);
        let public = SocketAddr::new(ip("203.0.113.13"), 40000);
        let pingers: Vec<_> = (0..BEFORE_PLAY_PER_ADDRESS)
            .map(|_| {
                let (client, server) = socket_pair();
                let thread = admit(&lan.shared, server, public).expect("a ping is served");
                (status_request(client), thread)
            })
            .collect();
        for (c, thread) in pingers {
            thread.join().unwrap();
            drop(c);
        }
        assert_eq!(
            counted_outcome(&lan.shared, flood::Outcome::StatusAnswered),
            3
        );
        assert_eq!(
            counted_outcome(&lan.shared, flood::Outcome::LoginTimeout),
            0
        );
    }

    /// A socket that sent part of a handshake and then nothing is closed by the same timeout, as
    /// a login timeout: it isn't silent, and no strike. With status off as with it on.
    #[test]
    #[ignore = "daily"]
    fn a_partial_handshake_is_no_silent_socket() {
        use std::io::Write;
        let runs: Vec<_> = [true, false]
            .into_iter()
            .map(|status| {
                let (lan, _) = flood_lan(true);
                lan.shared.set_enable_status(status);
                let public = SocketAddr::new(ip("203.0.113.15"), 40000);
                let (mut client, server) = socket_pair();
                client.write_all(&[0x10]).unwrap();
                let thread = admit(&lan.shared, server, public).expect("served");
                (lan, client, thread, public)
            })
            .collect();
        for (lan, client, thread, public) in runs {
            thread.join().unwrap();
            drop(client);
            assert_eq!(
                counted_outcome(&lan.shared, flood::Outcome::LoginTimeout),
                1
            );
            assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Silent), 0);
            assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 0);
        }
    }

    /// A minute's report that comes due as a player reaches play is written once the socket is
    /// posted to the I/O pool: while the log blocks, the player's socket is already served.
    #[test]
    #[ignore = "daily"]
    fn a_blocked_report_leaves_the_players_socket_served() {
        use std::sync::{Condvar, mpsc};
        let (blocked, writing) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let held = gate.clone();
        let config = NetConfig {
            announce: false,
            listen: false,
            log: Some(NetLog {
                write: Arc::new(move |_, _, line| {
                    if line.contains("before play last minute") {
                        let _ = blocked.lock().unwrap().send(());
                        let (open, wake) = &*held;
                        let mut open = open.lock().unwrap();
                        while !*open {
                            open = wake.wait(open).unwrap();
                        }
                    }
                }),
                lang: Arc::new(Default::default()),
                log_ips: true,
            }),
            ..NetConfig::loopback(0, "Flood".into(), 20)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        // Something ended and a minute went by: the next end, the player's, makes the report due.
        let first = lan.shared.count(ip("203.0.113.41")).unwrap();
        lan.shared
            .close_before_play(&first.3, flood::Outcome::Other);
        lan.shared.clock.advance(flood::REPORT_EVERY);
        let (client, server) = socket_pair();
        let thread = admit(
            &lan.shared,
            server,
            SocketAddr::new(ip("198.51.100.41"), 40000),
        )
        .expect("served");
        let mut c = start_guest_login(client, "Guest");
        finish_guest_login(&mut c);
        loop {
            let (id, body) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &body).unwrap() {
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())
                        .unwrap();
                }
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())
                        .unwrap();
                    break;
                }
                cfg::Clientbound::Disconnect(d) => panic!("refused: {d:?}"),
                _ => {}
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let joined = 'joined: loop {
            assert!(Instant::now() < deadline, "the player never reached play");
            for receipt in lan.poll() {
                if let (NetEvent::Joined(joined), _) = receipt.into_parts() {
                    break 'joined joined;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        writing
            .recv_timeout(Duration::from_secs(10))
            .expect("the report is being written");
        joined
            .sender
            .send(play::Clientbound::KeepAlive(cfg::KeepAlive { id: 41 }).encode());
        c.reader
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let served = c.recv();
        let (open, wake) = &*gate;
        *open.lock().unwrap() = true;
        wake.notify_all();
        let (id, body) = served.expect("the player's socket is served while the log blocks");
        assert!(matches!(
            play::Clientbound::decode(id, &body).unwrap(),
            play::Clientbound::KeepAlive(cfg::KeepAlive { id: 41 })
        ));
        drop((joined, c));
        thread.join().unwrap();
    }

    /// A socket that never sends its first byte is closed by the handshake's timeout, as a slow
    /// handshake is, instead of holding its thread until a full server makes room; it counts as
    /// silent, a strike against its address.
    #[test]
    #[ignore = "daily"]
    fn a_silent_socket_times_out() {
        let (lan, _) = flood_lan(true);
        let public = SocketAddr::new(ip("203.0.113.14"), 40000);
        let (_silent, server) = socket_pair();
        let thread = admit(&lan.shared, server, public).expect("served");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !thread.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the silent socket is still served"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(counted_outcome(&lan.shared, flood::Outcome::Silent), 1);
        assert_eq!(lan.shared.flood.lock().unwrap().strikes(public.ip()), 1);
    }

    /// An admitted login holds a player's place through configuration (a resource pack may take
    /// minutes): a full server doesn't close it to make room, and it goes on configuring.
    #[test]
    #[ignore = "daily"]
    fn a_full_server_never_closes_an_admitted_login() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Admitted".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let (client, server) = socket_pair();
        let thread =
            admit(shared, server, SocketAddr::new(ip("198.51.100.42"), 40000)).expect("served");
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let rest: Vec<Counted> = (1..most)
            .map(|_| shared.count(ip("127.0.0.1")).unwrap())
            .collect();
        let mut c = start_guest_login(client, "Guest");
        finish_guest_login(&mut c);
        let packs = loop {
            let (id, body) = c.recv().unwrap();
            match cfg::Clientbound::decode(id, &body).unwrap() {
                cfg::Clientbound::SelectKnownPacks(p) => break p,
                cfg::Clientbound::Disconnect(d) => panic!("refused: {d:?}"),
                _ => {}
            }
        };
        // Configuring, and long enough that a waiting connection would be closed.
        for w in shared.waiting.lock().unwrap().iter_mut() {
            w.since -= MAKE_ROOM_AFTER * 2;
        }
        assert!(
            shared.count(ip("203.0.113.42")).is_none(),
            "a full server closed an admitted login to make room"
        );
        c.send(&cfg::Serverbound::SelectKnownPacks(packs).encode())
            .unwrap();
        let (id, body) = c.recv().expect("still configuring");
        assert!(!matches!(
            cfg::Clientbound::decode(id, &body).unwrap(),
            cfg::Clientbound::Disconnect(_)
        ));
        drop((c, rest));
        thread.join().unwrap();
    }

    /// An admitted login whose client sends a configuration frame a byte at a time is closed at
    /// the configuration limit, and its player's place is given back: a byte now and then no
    /// longer keeps a stalled session in a place for good.
    #[test]
    fn a_login_that_trickles_bytes_is_closed_and_its_place_given_back() {
        use std::io::Write;
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Trickle".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        shared.configuration_limits.lock().unwrap().automatic = Duration::from_millis(500);
        let (client, server) = socket_pair();
        let mut raw = client.try_clone().unwrap();
        let thread =
            admit(shared, server, SocketAddr::new(ip("198.51.100.43"), 40000)).expect("served");
        let mut c = start_guest_login(client, "Slow");
        finish_guest_login(&mut c);
        loop {
            let (id, body) = c.recv().unwrap();
            if let cfg::Clientbound::SelectKnownPacks(_) =
                cfg::Clientbound::decode(id, &body).unwrap()
            {
                break;
            }
        }
        assert_eq!(shared.online(), 1, "admitted: the place is taken");
        // The known packs' answer, as a frame of 200 bytes sent a byte every 20 ms.
        let trickle = std::thread::spawn(move || {
            let _ = raw.write_all(&[200, 1]);
            for _ in 0..400 {
                if raw.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        while shared.online() > 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            shared.online(),
            0,
            "the place is still held after {:?}",
            start.elapsed()
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        thread.join().unwrap();
        drop(c);
        trickle.join().unwrap();
    }

    /// A login whose client stops reading in configuration (a small receive window it never
    /// drains) leaves the server's writes blocked, each renewing its write timeout with any
    /// progress: the configuration's deadline still closes it and gives its place back.
    #[test]
    fn a_login_that_stops_reading_in_configuration_loses_its_place_at_the_deadline() {
        use horizon_protocol::packets::configuration::{self, ServerLink, ServerLinkKind};
        // Half a megabyte of links, sent uncompressed before the client's first answer.
        let links = (0..32)
            .map(|n| ServerLink {
                kind: ServerLinkKind::Known(n % 9),
                link: format!("https://example.invalid/{n}/{}", "x".repeat(16_000)),
            })
            .collect();
        let config = NetConfig {
            announce: false,
            listen: false,
            compression_threshold: -1,
            server_links: links,
            ..NetConfig::loopback(0, "Stall".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        shared.configuration_limits.lock().unwrap().automatic = Duration::from_secs(1);
        // A small window on each side: the server's writes block once a few kilobytes wait.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let socket =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        socket
            .connect(&listener.local_addr().unwrap().into())
            .unwrap();
        let client: TcpStream = socket.into();
        let server = listener.accept().unwrap().0;
        socket2::SockRef::from(&server)
            .set_send_buffer_size(4096)
            .unwrap();
        let thread =
            admit(shared, server, SocketAddr::new(ip("198.51.100.45"), 40000)).expect("served");
        let mut c = start_guest_login(client, "Stall");
        let mut threshold = None;
        let options = loop {
            let (id, body) = c.recv().unwrap();
            match login::Clientbound::decode(id, &body).unwrap() {
                login::Clientbound::SetupCompression(t) => threshold = Some(t.threshold),
                login::Clientbound::LoginFinished(done) => break done.options,
                other => panic!("unexpected login packet {other:?}"),
            }
        };
        assert_eq!(shared.online(), 1, "admitted: the place is taken");
        // It answers blind and reads nothing more: the server sends all it has, then hands its
        // writer over to play, which drains what the client never reads.
        horizon_protocol::login_client::apply_connection_options(
            &mut c,
            options,
            threshold,
            None,
            &login::Serverbound::LoginAcknowledged(Empty).encode(),
        )
        .unwrap();
        for packet in [
            configuration::Serverbound::SelectKnownPacks(configuration::SelectKnownPacks {
                packs: Vec::new(),
            })
            .encode(),
            configuration::Serverbound::FinishConfiguration(Empty).encode(),
        ] {
            c.send(&packet).unwrap();
        }
        let start = Instant::now();
        while shared.online() > 0 && start.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let held = start.elapsed();
        drop(c);
        let _ = thread.join();
        assert!(
            held < Duration::from_secs(4),
            "a client that reads nothing held the place for {held:?} past a 1 s limit"
        );
    }

    /// What a client of this release downloads in configuration from a server of the real data,
    /// in bytes on the wire and before compression, with the core pack known (vanilla) and with
    /// none: a slow line moves it far within the 120 s configuration limit. Needs the prepared
    /// resources (`HORIZON_TEST_RESOURCES`, or the checkout's `.local`); prints its numbers.
    #[test]
    fn the_configuration_payload_of_the_real_data() {
        use std::path::{Path, PathBuf};
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("registries.json").exists() {
            return;
        }
        let none = &horizon_world::loot::PackOverlay::NONE;
        let sync = Arc::new(
            data::SyncData::load(
                &root,
                none,
                &horizon_world::item_defaults::read(&root).unwrap(),
                &crate::test_resources::server_sources(&root, none),
            )
            .unwrap(),
        );
        for known in [true, false] {
            let config = NetConfig {
                announce: false,
                listen: false,
                ..NetConfig::loopback(0, "Measure".into(), 1)
            };
            let lan = Lan::start_with(sync.clone(), config).unwrap();
            let (client, server) = socket_pair();
            let thread = admit(
                &lan.shared,
                server,
                SocketAddr::new(ip("198.51.100.46"), 40000),
            )
            .expect("served");
            let mut c = Connection::from_stream(client).unwrap();
            c.reader
                .set_read_timeout(Some(Duration::from_secs(30)))
                .unwrap();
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
                    name: "Measure".into(),
                    uuid: offline_uuid("Measure"),
                })
                .encode(),
            )
            .unwrap();
            let mut threshold = None;
            let options = loop {
                let (id, body) = c.recv().unwrap();
                match login::Clientbound::decode(id, &body).unwrap() {
                    login::Clientbound::SetupCompression(t) => threshold = Some(t.threshold),
                    login::Clientbound::LoginFinished(done) => break done.options,
                    other => panic!("unexpected login packet {other:?}"),
                }
            };
            // LoginFinished's options turn compression on around the acknowledgement.
            horizon_protocol::login_client::apply_connection_options(
                &mut c,
                options,
                threshold,
                None,
                &login::Serverbound::LoginAcknowledged(Empty).encode(),
            )
            .unwrap();
            let wire = c
                .reader
                .counters
                .bytes_in
                .load(std::sync::atomic::Ordering::Relaxed);
            let (mut plain, mut packets, started) = (0usize, 0usize, Instant::now());
            loop {
                let (id, body) = c.recv().unwrap();
                plain += body.len();
                packets += 1;
                match cfg::Clientbound::decode(id, &body) {
                    Ok(cfg::Clientbound::SelectKnownPacks(p)) => {
                        let packs = if known { p.packs } else { Vec::new() };
                        c.send(
                            &cfg::Serverbound::SelectKnownPacks(cfg::SelectKnownPacks { packs })
                                .encode(),
                        )
                        .unwrap();
                    }
                    Ok(cfg::Clientbound::FinishConfiguration(_)) => break,
                    _ => {}
                }
            }
            let wire = c
                .reader
                .counters
                .bytes_in
                .load(std::sync::atomic::Ordering::Relaxed)
                - wire;
            println!(
                "configuration payload ({}): {wire} bytes on the wire, {plain} before compression, \
                 {packets} packets, {:?} on loopback",
                if known {
                    "core pack known"
                } else {
                    "no pack known"
                },
                started.elapsed()
            );
            assert!(wire < 16 << 20);
            drop(c);
            let _ = thread.join();
        }
    }

    /// An admitted login whose client sends its login acknowledgment a byte at a time is closed at
    /// the configuration limit, and its player's place is given back: the acknowledgment is the
    /// first of the steps the client completes by itself, under the same limit.
    #[test]
    fn a_login_that_trickles_its_acknowledgment_is_closed_and_its_place_given_back() {
        use std::io::Write;
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Trickle".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        shared.configuration_limits.lock().unwrap().automatic = Duration::from_millis(500);
        let (client, server) = socket_pair();
        let mut raw = client.try_clone().unwrap();
        let thread =
            admit(shared, server, SocketAddr::new(ip("198.51.100.44"), 40000)).expect("served");
        let mut c = start_guest_login(client, "Ack");
        // 26.4 turns compression on only around the acknowledgement, which this client sends raw.
        loop {
            let (id, body) = c.recv().unwrap();
            match login::Clientbound::decode(id, &body).unwrap() {
                login::Clientbound::SetupCompression(_) => {}
                login::Clientbound::LoginFinished(_) => break,
                other => panic!("unexpected login packet {other:?}"),
            }
        }
        assert_eq!(shared.online(), 1, "admitted: the place is taken");
        // The acknowledgment, as a frame of 200 bytes sent a byte every 20 ms.
        let trickle = std::thread::spawn(move || {
            let _ = raw.write_all(&[200, 1]);
            for _ in 0..400 {
                if raw.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        while shared.online() > 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            shared.online(),
            0,
            "the place is still held after {:?}",
            start.elapsed()
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        thread.join().unwrap();
        drop(c);
        trickle.join().unwrap();
    }

    /// Admission and making room never interleave: a connection a full server closed first gets
    /// no place, and one admitted first has left the waiting list with its place, so there is
    /// nothing to close.
    #[test]
    fn admission_and_making_room_never_interleave() {
        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Race".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let (_client, server) = socket_pair();
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let held: Vec<Counted> = (0..most).map(|_| shared.count(local).unwrap()).collect();
        let address = SocketAddr::new(local, 40000);
        shared.wait(&held[0], &server);
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        assert!(
            shared.make_room(),
            "the oldest waiting connection is closed"
        );
        assert!(
            shared
                .try_admit_counted(address, 7, "Closed", Some(&held[0]))
                .is_some(),
            "a connection closed to make room took a player's place"
        );
        assert_eq!(shared.online(), 0);
        shared.wait(&held[1], &server);
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        assert!(
            shared
                .try_admit_counted(address, 8, "First", Some(&held[1]))
                .is_none()
        );
        assert!(!shared.make_room(), "an admitted login is never closed");
        assert_eq!(shared.online(), 1);
        drop(held);
    }

    #[test]
    #[ignore = "daily"]
    fn a_full_server_closes_the_connection_that_waited_longest() {
        // With a log writer, as on a dedicated server: making room logs, and must not deadlock.
        let lines = Arc::new(Mutex::new(Vec::<String>::new()));
        let into = lines.clone();
        let config = NetConfig {
            announce: false,
            listen: false,
            log: Some(NetLog {
                write: Arc::new(move |_, _, line| into.lock().unwrap().push(line.to_owned())),
                lang: Arc::new(Default::default()),
                log_ips: true,
            }),
            ..NetConfig::loopback(0, "Room".into(), 1)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), config).unwrap();
        let shared = &lan.shared;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server_side, _) = listener.accept().unwrap();
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let most = shared.max_players() + SPARE_CONNECTIONS;
        let mut held: Vec<Counted> = (0..most).map(|_| shared.count(ip).unwrap()).collect();
        // A player who reached the game, and a socket that never finished its login.
        let playing = shared.count(ip);
        assert!(playing.is_none(), "full");
        shared.wait(&held[1], &server_side);
        assert!(shared.count(ip).is_none(), "a fresh wait isn't closed");
        shared.waiting.lock().unwrap()[0].since -= MAKE_ROOM_AFTER * 2;
        let newcomer = shared.count(ip).expect("room made");
        let mut byte = [0u8; 1];
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(
            client.read(&mut byte).unwrap(),
            0,
            "the waiting socket was closed"
        );
        assert!(shared.waiting.lock().unwrap().is_empty());
        assert!(shared.count(ip).is_none(), "nothing else to close");
        let logged = lines.lock().unwrap().clone();
        assert_eq!(logged.len(), 1, "one report a minute: {logged:?}");
        assert!(logged[0].contains("127.0.0.1"), "{logged:?}");
        // Its thread ends and uncounts it; an admitted connection is never closed.
        held.remove(1);
        shared.wait(&newcomer, &server_side);
        assert!(shared.leave_waiting(&newcomer));
        assert!(shared.waiting.lock().unwrap().is_empty());
        drop((held, newcomer));
        assert_eq!(shared.connections.load(Ordering::Acquire), 0);
    }
}
