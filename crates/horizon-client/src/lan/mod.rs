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
pub mod chunk_watch;
pub mod chunks;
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
pub mod forwarding;
pub mod guest;
pub mod guest_list;
pub mod handoff;
pub mod handshake_gate;
pub mod hub;
pub mod import;
mod io_pool;
pub mod menu;
pub mod menu_extra_rev;
pub mod packet_counts;
#[cfg(test)]
mod payload_bounds_tests;
pub mod ping_ledger;
pub mod player_shown;
pub mod playerdata;
pub mod prediction;
pub mod recipe_snapshot;
pub mod recipes;
mod recording;
mod registry_names;
pub mod scoreboard;
mod sound_order;
mod terrain_view;
pub mod tracking;
pub mod viewed_levels;
pub mod waypoints;

pub use body::Body;
pub use conn::{Holding, PlayerSender, flush_all};
use horizon_protocol::packets::play;
use horizon_protocol::{
    GAME_VERSION, PROTOCOL_VERSION, crypto::uuid_string, packets::configuration::ClientInformation,
    text::translatable,
};
use std::{
    collections::HashMap,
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
    crate::net::ingress::channel(96 << 20, NetEvent::ingress_charge)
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

/// online-mode=true: the key pair the server made at startup
/// (MinecraftServer.initializeKeyPair) and how players are verified.
pub struct OnlineMode {
    pub key: horizon_protocol::rsa::RsaPrivateKey,
    /// The public key as X.509 (PublicKey.getEncoded), sent in the hello.
    pub public_der: Vec<u8>,
    /// prevent-proxy-connections: the session service also checks the address.
    pub prevent_proxy: bool,
}

impl OnlineMode {
    /// MinecraftServer.initializeKeyPair.
    pub fn generate(prevent_proxy: bool) -> Result<Self, String> {
        let key = horizon_protocol::rsa::RsaPrivateKey::generate(1024)
            .map_err(|e| format!("Failed to generate key pair: {e}"))?;
        Ok(Self {
            public_der: key.public_der(),
            key,
            prevent_proxy,
        })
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
/// The server.properties key (server.toml's `server.accept_older_clients`) that lets 26.2 clients join
/// (off unless "true").
pub const ACCEPT_OLDER_CLIENTS: &str = "horizon-accept-older-clients";
/// What a 26.2 client is told while only its packet ids are translated (#10404).
pub const OLDER_CLIENTS_UNFINISHED: &str =
    "This server lets 26.2 join, but Horizon cannot translate 26.2 yet: join with 26.3";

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
    pub hide_online_players: bool,
    /// server-icon.png (64x64 PNG bytes).
    pub favicon: Option<Vec<u8>>,
    /// Secure chat (a dedicated server; none on a LAN world).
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
    /// `horizon-accept-older-clients` (off): a client of 26.2 joins too, its packets renumbered
    /// (horizon_protocol::adapter::ClientSession). Off, it is turned away as vanilla turns it away.
    pub accept_older_clients: bool,
    /// Lets an older client past configuration although only its packet ids are translated yet
    /// (#10404's later parts translate the registry ids and the packets whose layout changed): for tests
    /// of the id renumbering, never in server.toml. False, such a client is told
    /// [`OLDER_CLIENTS_UNFINISHED`] before any registry data, tag or play packet would reach it in 26.3's
    /// ids and layouts.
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

/// A dedicated server's secure chat (DedicatedServer.enforceSecureProfile,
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
    motd: Mutex<String>,
    max_players: AtomicUsize,
    hide_online_players: AtomicBool,
    enable_status: AtomicBool,
    /// `DedicatedServer.setAcceptsTransfers`: whether a login by transfer from another server
    /// is accepted (`accepts-transfers`), live.
    accepts_transfers: AtomicBool,
    /// PlayerList.players in join order: profile id, name, and `ServerPlayer.allowsListing`
    /// (the client's "Allow Server Listings", true until its client information says otherwise).
    online: Mutex<Vec<(u128, String, bool)>>,
    next: AtomicU32,
    stop: AtomicBool,
    random: Mutex<u64>,
    /// Connections accepted from the network whose thread still runs.
    connections: AtomicUsize,
    /// Those connections by address.
    by_address: Mutex<HashMap<IpAddr, usize>>,
    /// Those not admitted yet (handshake, status, login up to `try_admit`), oldest first.
    waiting: Mutex<Vec<Waiting>>,
    next_connection: AtomicU64,
    /// Those whose play ended, waiting for their writer to finish.
    closing: AtomicUsize,
    /// Connections turned away since the last report of them, and when that was.
    turned_away: Mutex<(usize, Option<Instant>)>,
    /// A stop waits for a proxy to move the players out (`arrivals::StopWait`): no login comes in.
    shutting_down: AtomicBool,
    /// Whether a mod listens to `server_list_ping`: the game sets it each tick, and a status
    /// request is then put to the game thread ([`Self::status_for`]).
    status_hook: AtomicBool,
    /// The status requests waiting for the mods, oldest first.
    status_asks: Mutex<std::collections::VecDeque<StatusAsk>>,
    /// The mods' say over a login connection's handshake (`player_handshake`).
    pub handshake: handshake_gate::Gate,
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
        // two logins as one profile (or two waiting for its old session to go) can't both get
        // in: the first takes the place, and the other waits for it as for any duplicate.
        let mut deadline = None;
        loop {
            {
                let mut online = self.online.lock().unwrap();
                if online.len() >= self.max_players() && !bypass {
                    return Some(translatable("multiplayer.disconnect.server_full", &[]));
                }
                if !online.iter().any(|(u, _, _)| *u == uuid) {
                    online.push((uuid, name.to_owned(), true));
                    return None;
                }
            }
            let deadline = *deadline.get_or_insert_with(|| {
                let _ = self.events.send_over_budget(NetEvent::Duplicate(uuid));
                Instant::now() + Duration::from_secs(30)
            });
            if Instant::now() > deadline {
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
    /// What `MinecraftServer.buildServerStatus` puts in the answer, before the mods change it.
    pub fn status_parts(&self) -> StatusParts {
        use crate::server::json::Json;
        let online: Vec<(u128, String, bool)> = self.online.lock().unwrap().clone();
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
            online: i32::try_from(self.online()).unwrap_or(i32::MAX),
            max_players: i32::try_from(self.max_players()).unwrap_or(i32::MAX),
            sample,
            hide_players: false,
        }
    }
    /// `ServerStatus.CODEC`: the description, players with their sample, version, favicon and
    /// enforcesSecureChat when true.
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
pub struct Lan {
    pub shared: Arc<Shared>,
    events: crate::net::ingress::Consumer<NetEvent>,
    pub port: u16,
    listener: Option<JoinHandle<()>>,
    /// Stops the accept loop alone: local connections stay.
    listener_stop: Arc<AtomicBool>,
    /// The multicast announcement (LanServerPinger); absent when the socket failed.
    _pinger: Option<discovery::Pinger>,
}
impl Lan {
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
        let (tx, events) = event_channel();
        let (listen, port, announce) = (config.listen, config.port, config.announce);
        let hide_online_players = config.hide_online_players;
        let enable_status = config.enable_status;
        let shared = Arc::new(Shared {
            payload_local: crate::raw_payloads::Local::capture(crate::raw_payloads::Side::Server)
                .map_err(io::Error::other)?,
            sync: Mutex::new(sync),
            events: tx,
            motd: Mutex::new(config.motd.clone()),
            max_players: AtomicUsize::new(config.max_players),
            hide_online_players: AtomicBool::new(hide_online_players),
            enable_status: AtomicBool::new(enable_status),
            accepts_transfers: AtomicBool::new(config.accepts_transfers),
            online: Mutex::new(Vec::new()),
            next: AtomicU32::new(1),
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            by_address: Mutex::new(HashMap::new()),
            waiting: Mutex::new(Vec::new()),
            next_connection: AtomicU64::new(0),
            closing: AtomicUsize::new(0),
            turned_away: Mutex::new((0, None)),
            shutting_down: AtomicBool::new(false),
            status_hook: AtomicBool::new(false),
            status_asks: Mutex::new(std::collections::VecDeque::new()),
            handshake: handshake_gate::Gate::default(),
            random: Mutex::new(horizon_java_properties::now_millis() as u64 | 1),
            config,
        });
        let mut lan = Self {
            shared,
            events,
            port: 0,
            listener: None,
            listener_stop: Arc::new(AtomicBool::new(false)),
            _pinger: None,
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
/// one of those.
const PER_ADDRESS: usize = 10;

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

/// A network connection not playing yet.
struct Waiting {
    id: u64,
    since: Instant,
    stream: TcpStream,
}

thread_local! {
    /// The [`Waiting`] connection this thread serves.
    static WAITING: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// An accepted connection, uncounted once its thread ends (or couldn't start).
struct Counted(Arc<Shared>, IpAddr, u64);
impl Drop for Counted {
    fn drop(&mut self) {
        self.0
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| w.id != self.2);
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
    /// Counts a connection from `ip`, or None when `ip` holds its own most, or the server its
    /// most and no connection that waits could be closed to make room ([`Shared::make_room`]).
    fn count(self: &Arc<Self>, ip: IpAddr) -> Option<Counted> {
        let most = self.max_players().saturating_add(SPARE_CONNECTIONS);
        let here = |by: &HashMap<IpAddr, usize>| by.get(&ip).copied().unwrap_or(0);
        let by = self.by_address.lock().unwrap_or_else(|e| e.into_inner());
        if here(&by) >= PER_ADDRESS && !shared_address(ip) {
            return None;
        }
        // make_room logs, which reads by_address: never call it holding that lock.
        drop(by);
        if self.connections.load(Ordering::Acquire) >= most && !self.make_room() {
            return None;
        }
        let mut by = self.by_address.lock().unwrap_or_else(|e| e.into_inner());
        let n = here(&by) + 1;
        by.insert(ip, n);
        self.connections.fetch_add(1, Ordering::AcqRel);
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed);
        Some(Counted(self.clone(), ip, id))
    }

    /// Notes `stream`, counted as `counted`, as waiting until its login is admitted.
    fn wait(&self, counted: &Counted, stream: &TcpStream) {
        if let Ok(stream) = stream.try_clone() {
            let w = Waiting {
                id: counted.2,
                since: Instant::now(),
                stream,
            };
            self.waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(w);
        }
    }

    /// The connection this thread serves was admitted ([`Self::try_admit`]) and holds a
    /// player's place now, through configuration and play: a full server no longer closes it.
    pub(crate) fn admitted(&self) {
        if let Some(id) = WAITING.take() {
            self.waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|w| w.id != id);
        }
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
        let _ = oldest.stream.shutdown(std::net::Shutdown::Both);
        waiting.remove(0);
        drop(waiting);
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
        let before_play = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).len();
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
                    format!("{ip} ({n})")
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
                 {most} places taken ({before_play} not yet admitted, {closing} closing), by \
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
                let addr = canonical(addr);
                // `connection_accepted`: the mods may turn a socket away before anything is
                // read from it, or a thread or a place is spent on it.
                if conn::refused_on_accept(addr.ip()) {
                    drop(stream);
                    continue;
                }
                // A thread a connection, where vanilla's Netty has a few for all: past the players
                // the server takes and [`SPARE_CONNECTIONS`] more (logins, server-list pings), a
                // new one is closed at once, so that a flood of sockets can't use up the threads a
                // container allows and crash the server.
                let Some(counted) = shared.count(addr.ip()) else {
                    drop(stream);
                    shared.turned_away();
                    continue;
                };
                shared.wait(&counted, &stream);
                // Configuration payload handlers of wasm mods run on this thread.
                let _ = horizon_guest_stack::spawn("horizon-lan-conn".into(), move || {
                    WAITING.set(Some(counted.2));
                    handle(stream, addr, counted);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
fn handle(stream: TcpStream, addr: SocketAddr, counted: Counted) {
    let _ = stream.set_nonblocking(false);
    let shared = counted.0.clone();
    if let Err(e) = conn::serve(stream, addr, shared, counted)
        && std::env::var_os("HORIZON_NET_DEBUG").is_some()
    {
        log::warn!("[lan] {addr}: {e}");
    }
}

/// HttpUtil.getAvailablePort: a free local port.
pub fn available_port() -> u16 {
    let bind = if cfg!(test) || test_loopback() {
        "127.0.0.1"
    } else {
        "0.0.0.0"
    };
    TcpListener::bind((bind, 0))
        .and_then(|l| l.local_addr())
        .map_or(25565, |a| a.port())
}

/// Same-machine harnesses opt in; real LAN runs keep the normal network interfaces.
pub(super) fn test_loopback() -> bool {
    std::env::var_os("HORIZON_TEST_LOOPBACK").is_some_and(|v| v == "1")
}

#[cfg(test)]
mod tests {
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
    use super::conn::MEMORY_ADDRESS;
    use super::*;
    use std::{io::Read, time::Instant};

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
            let accept = mod_platform::testing::inherit_mods(move |listener: &TcpListener| {
                accept_loop(listener.try_clone().unwrap(), shared.clone(), &stopped);
            });
            let worker = spawn_accept(move || accept(&listener)).unwrap();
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
        assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER"), taken);
        assert_eq!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner"), taken);
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 3, "Guest").is_none());
        assert_eq!(lan.shared.online(), 2);

        let dedicated = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "Dedicated".into(), 8)
        };
        let lan = Lan::start_with(Arc::new(data::SyncData::empty()), dedicated).unwrap();
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 1, "Owner").is_none());
        assert!(lan.shared.try_admit(MEMORY_ADDRESS, 2, "oWNER").is_none());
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
        assert!(lan.shared.status_json().contains("\"sample\""));
        lan.shared.set_hide_online_players(true);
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
        if TcpListener::bind("[::1]:0").is_err() {
            eprintln!("skipped: no IPv6 loopback");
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
            r#"{"description":"Status","players":{"max":8,"online":0},"version":{"name":"26.3","protocol":775}}"#
        );
        assert!(lan.shared.take_status_asks().is_empty());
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
            r#"{"description":"Hello","players":{"max":100,"online":3,"sample":[{"id":"12345678-9abc-def0-1234-56789abcdef0","name":"Alice"}]},"version":{"name":"26.3","protocol":775}}"#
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
            r#"{"description":"Status","version":{"name":"26.3","protocol":775}}"#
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
        let mut one: Vec<Counted> = (0..PER_ADDRESS)
            .map(|_| lan.shared.count(ip("203.0.113.7")).unwrap())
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

    #[test]
    #[ignore = "daily"]
    fn a_full_server_closes_the_connection_that_waited_longest() {
        use std::io::Read;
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
        WAITING.set(Some(newcomer.2));
        shared.admitted();
        assert!(shared.waiting.lock().unwrap().is_empty());
        drop((held, newcomer));
        assert_eq!(shared.connections.load(Ordering::Acquire), 0);
    }
}
