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
mod lifts;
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
pub mod status_icon;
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
        Arc, Mutex, PoisonError,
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
/// fetched in the background from startup.
pub struct SecureChat {
    /// enforce-secure-profile, in online mode.
    pub enforce: bool,
    keys: Arc<std::sync::OnceLock<Vec<horizon_protocol::rsa::RsaPublicKey>>>,
    started: std::time::Instant,
}

impl SecureChat {
    pub fn new(
        enforce: bool,
        fetch: impl FnOnce() -> Vec<horizon_protocol::rsa::RsaPublicKey> + Send + 'static,
    ) -> Self {
        let keys = Arc::new(std::sync::OnceLock::new());
        let slot = keys.clone();
        let spawned = std::thread::Builder::new()
            .name("Services keys".into())
            .spawn(move || {
                // A fetch that panics has no keys: `keys` would wait for it forever.
                let fetched = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fetch));
                let _ = slot.set(fetched.unwrap_or_default());
            });
        if spawned.is_err() {
            let _ = keys.set(Vec::new());
        }
        Self {
            enforce,
            keys,
            started: std::time::Instant::now(),
        }
    }
    /// The integrated server's, one for the whole game as `Minecraft.services()` is: fetched from
    /// the first call (at launch, so a world rarely finds it still out), and again for a world
    /// opened after a fetch that got no keys or a day after the last one.
    pub fn integrated() -> Arc<Self> {
        static SHARED: Mutex<Option<Arc<SecureChat>>> = Mutex::new(None);
        Self::shared(&SHARED, || {
            use horizon_server_files::profiles;
            profiles::fetch_profile_key_keys(&profiles::discovery_url()).unwrap_or_else(|e| {
                log::error!("{e}");
                Vec::new()
            })
        })
    }
    fn shared(
        slot: &Mutex<Option<Arc<Self>>>,
        fetch: impl FnOnce() -> Vec<horizon_protocol::rsa::RsaPublicKey> + Send + 'static,
    ) -> Arc<Self> {
        const REFRESH: Duration = Duration::from_secs(24 * 60 * 60);
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(chat) = slot.as_ref().filter(|chat| {
            chat.keys.get().is_none_or(|keys| !keys.is_empty()) && chat.started.elapsed() < REFRESH
        }) {
            return chat.clone();
        }
        // IntegratedServer keeps MinecraftServer.enforceSecureProfile's false.
        slot.insert(Arc::new(Self::new(false, fetch))).clone()
    }
    /// Whether [`Self::keys`] answers without waiting for the services.
    pub fn ready(&self) -> bool {
        self.keys.get().is_some()
    }
    /// The keys players' chat keys must be signed by (none when the
    /// services couldn't be reached). Waits for the fetch, as authlib's
    /// RetryableFetch does.
    pub fn keys(&self) -> &[horizon_protocol::rsa::RsaPublicKey] {
        self.keys.wait()
    }
    /// enforceSecureProfile: enforced, and able to check keys.
    pub fn enforced(&self) -> bool {
        self.enforce && !self.keys().is_empty()
    }
}

/// A player whose file is still theirs though no roster entry says so: who left and is not saved yet
/// ([`Shared::hold_logout`]), or who has read it and is not placed yet ([`hub::Hub::hold_login`]).
pub struct Logout {
    uuid: u128,
    abandoned: Option<Arc<AtomicBool>>,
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
    /// The players who left and are not saved yet, and those not placed yet, whichever hub holds them ([`Logout`]).
    logouts: Mutex<Vec<std::sync::Weak<Logout>>>,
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
    /// `ServerConnectionListener.sessionId`: one random UUID for every login, until the
    /// last network connection ends.
    session: Mutex<Option<u128>>,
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
    /// `ServerConnectionListener.getSessionId`.
    fn session_id(&self) -> u128 {
        *self
            .session
            .lock()
            .unwrap()
            .get_or_insert_with(|| playerdata::ints_uuid(crate::save::random_uuid()))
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
        let refused = || (self.config.gate.as_ref()).and_then(|gate| gate(address, uuid, name));
        if let Some(reason) = refused() {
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
        // Whether a player holds the place at the first look. Who only waits for a save never kicks: whoever takes
        // the place meanwhile is another login waiting for the same save.
        let mut kicks = false;
        loop {
            // A hand-over to the next server that began meanwhile: none may come in behind it.
            if self.shutting_down.load(Ordering::Relaxed) {
                return Some(translatable("multiplayer.disconnect.server_shutdown", &[]));
            }
            let holds_place = {
                let mut online = self.online.lock().unwrap();
                if online.len() >= self.max_players() && !bypass {
                    return Some(translatable("multiplayer.disconnect.server_full", &[]));
                }
                let holds_place = online.iter().any(|(u, _, _)| *u == uuid);
                // The region that holds the last session saves it on its own thread: the player file is read only
                // after that.
                if !holds_place && !self.still_leaving(uuid) {
                    if counted.is_some_and(|counted| !self.leave_waiting(counted)) {
                        return Some(translatable("multiplayer.disconnect.server_full", &[]));
                    }
                    online.push((uuid, name.to_owned(), true));
                    drop(online);
                    // Their last session may have ended in a ban.
                    let reason = deadline.and_then(|_| refused());
                    if reason.is_some() {
                        self.release(uuid);
                    }
                    return reason;
                }
                if deadline.is_none() {
                    if holds_place && !self.playing.lock().unwrap().contains(&uuid) {
                        return Some(translatable("multiplayer.disconnect.duplicate_login", &[]));
                    }
                    kicks = holds_place;
                }
                // Less than a proxy in front waits for an answer, so the player is told why.
                deadline.get_or_insert_with(|| std::time::Instant::now() + Duration::from_secs(20));
                holds_place
            };
            if holds_place && kicks && !kicked {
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
    /// The player `uuid` left: a new login of theirs waits until the guard is dropped. One of a region that was let
    /// go (`abandoned`) no longer counts: nothing more of theirs is written.
    pub(crate) fn hold_logout(
        &self,
        uuid: u128,
        abandoned: Option<Arc<AtomicBool>>,
    ) -> Arc<Logout> {
        let guard = Arc::new(Logout { uuid, abandoned });
        let mut logouts = self.logouts.lock().unwrap();
        logouts.retain(|guard| guard.strong_count() != 0);
        logouts.push(Arc::downgrade(&guard));
        guard
    }
    pub(crate) fn logout_pending(&self, uuid: u128) -> bool {
        (self.logouts.lock().unwrap().iter())
            .filter_map(std::sync::Weak::upgrade)
            .any(|guard| {
                guard.uuid == uuid
                    && !(guard.abandoned.as_ref()).is_some_and(|a| a.load(Ordering::Acquire))
            })
    }
    /// Some hub still has the player `uuid`, or has not saved them since they left, or has not placed them yet. At a
    /// leave the guard is taken before the roster entry goes (`Hub::remove_guest`), at a login it goes after the entry
    /// is there (`Hub::release_login`): the roster is asked first, and stays as it is until the guards are.
    fn still_leaving(&self, uuid: u128) -> bool {
        let held = |e: &RosterEntry| {
            e.uuid == uuid && !(e.held_by.as_ref()).is_some_and(|by| by.load(Ordering::Acquire))
        };
        let roster = self.roster.lock().unwrap();
        roster.iter().any(held) || self.logout_pending(uuid)
    }
    /// Whether the player `uuid` is on the server, in any region: from the login that takes their place until their
    /// connection has closed and the save of their leave is written. Their file is theirs for that long.
    pub fn has_player(&self, uuid: u128) -> bool {
        self.has_login(uuid) || self.still_leaving(uuid)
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
    /// The watchdog's mark of the region that holds the player ([`Hub::abandoned`]); None while the server's
    /// game holds them or they are on their way to another one.
    pub held_by: Option<Arc<AtomicBool>>,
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
                let held_by = e.held_by.take();
                *e = entry;
                e.held_by = held_by;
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
    /// The players `theirs` names are held by the game with the mark `by` from now on ([`RosterEntry::held_by`]).
    pub(crate) fn roster_hold(&self, theirs: impl Fn(u32) -> bool, by: Option<&Arc<AtomicBool>>) {
        let mut roster = self.roster.lock().unwrap();
        for e in roster.iter_mut().filter(|e| theirs(e.conn)) {
            e.held_by = by.cloned();
        }
    }
    /// Every player, in any hub or between two.
    pub fn roster_players(&self) -> Vec<u128> {
        self.roster.lock().unwrap().iter().map(|e| e.uuid).collect()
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
            logouts: Mutex::default(),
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
            session: Mutex::default(),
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
        // Held over the count, so a connection that comes now waits and takes a new session.
        let mut session = self.0.session.lock().unwrap_or_else(|e| e.into_inner());
        // The integrated server's own player is a connection too, not counted here.
        if self.0.connections.fetch_sub(1, Ordering::AcqRel) == 1
            && self.0.config.singleplayer_profile.is_none()
        {
            *session = None;
        }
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
mod tests;
