//! A remote player: connection, position, chunk and entity views, and the
//! player state (inventory, health, game mode) that the host's gameplay code
//! operates on when it acts for them.
use super::prediction::{
    MoveBoundary,
    record::{Change, Record, Worn},
};
use super::{Joined, PlayerSender, entity::Tracker};
use crate::{
    items::ItemStack,
    motion::PlayerMotion,
    pose::{Dimensions, Pose},
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
};
#[cfg(test)]
use horizon_protocol::item::Stack;
use horizon_protocol::{
    attachment_sync, exhaustion_sync, head_rotation_sync,
    packets::{
        configuration::{ClientInformation, CustomPayload},
        play,
    },
    passage_sync, player_displacement,
};
use horizon_world::native_load_context::LoopContext;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
};

/// Unique across reconnects and server instances in this process, even when
/// the protocol's container id wraps back to the same number.
static NEXT_MENU_GENERATION: AtomicU64 = AtomicU64::new(1);

fn menu_generation() -> u64 {
    let mut generation = NEXT_MENU_GENERATION.load(Ordering::Relaxed);
    loop {
        let next = generation
            .checked_add(1)
            .expect("menu generation exhausted");
        match NEXT_MENU_GENERATION.compare_exchange_weak(
            generation,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return generation,
            Err(current) => generation = current,
        }
    }
}

/// GameType ids.
pub const SURVIVAL: i32 = 0;
pub const CREATIVE: i32 = 1;
pub const SPECTATOR: i32 = 3;

/// An effect as last sent in ClientboundUpdateMobEffectPacket.
#[derive(Clone, Debug, PartialEq)]
pub struct SentEffect {
    pub id: &'static str,
    pub amplifier: i32,
    pub flags: i8,
    pub duration: i32,
    pub tick_count: i32,
}

/// The scope of a sent boss bar: global (`/bossbar`) or tied to a level
/// (Ender Dragon, Wither, Raid) by dimension id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SentBossBarScope {
    Global,
    Level(String),
}

/// A boss bar as last sent to a viewer in `ClientboundBossEventPacket`, so a
/// change becomes one packet and a vanished bar emits `BossAction::Remove`.
#[derive(Clone, Debug)]
pub struct SentBossBar {
    pub id: u128,
    pub name: horizon_core::nbt::Tag,
    pub progress: f32,
    /// `BossBarColor` and `BossBarOverlay` ordinals.
    pub color: i32,
    pub overlay: i32,
    pub darken: bool,
    pub music: bool,
    pub fog: bool,
    pub scope: SentBossBarScope,
}

/// ServerGamePacketListenerImpl.CLIENT_LOADED_TIMEOUT_TIME.
pub const CLIENT_LOADED_TIMEOUT: u8 = 60;
/// Ticks after a join or a respawn that a client on its loading screen hovers without floating
/// (`Guest::loading_exempt_until`): enough for a slow client, too few to hover past by never
/// saying it loaded.
pub(super) const LOADING_GRACE: u64 = 300;
/// Ticks after a server teleport or a respawn that a client hovers in a chunk it wasn't sent
/// without floating (`Guest::unsent_exempt_until`): enough for the chunks of an `/rtp` to come.
pub(super) const ARRIVAL_GRACE: u64 = 200;
/// Ticks after a glide's landing that its moves excuse the prediction replay (`glide_landing`).
const GLIDE_LANDING: u8 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestKind {
    Network,
    Fake,
    /// Dedicated-server console virtual operator: hidden from players/simulation/tab/list/sleep/mobs,
    /// captures outbound chat/actionbar/title/menu packets into an in-memory ring buffer.
    VirtualOperator,
}

/// One physical connection's ordered main-thread input. Provider credit follows
/// the value through the inbox and derived HostEvent segments, never a wire-size
/// refund/re-reserve gap. Raw work is not subject to vanilla movement freezing.
pub enum InboxItem {
    Packet(
        play::Serverbound,
        Option<crate::net::ingress::ReceiveLease<super::NetEvent>>,
    ),
    Raw(
        Box<crate::raw_payloads::Delivery>,
        Option<crate::net::ingress::ReceiveLease<super::NetEvent>>,
    ),
    /// An acknowledgement retained while the player was frozen in a handover, which the
    /// `serverbound_packet` listeners never hear, or chat they heard before it was held
    /// (`Guest::chat_waits`): the engine handles it without asking them.
    Kept(
        play::Serverbound,
        Option<crate::net::ingress::ReceiveLease<super::NetEvent>>,
    ),
}
#[cfg(test)]
impl InboxItem {
    /// Unit-test input without a network provider reservation.
    pub fn uncredited(packet: play::Serverbound) -> Self {
        Self::Packet(packet, None)
    }
}

/// What a player's game does for them once it holds them where they stand ([`Guest::after_arrival`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterArrival {
    /// A respawn at the world spawn: find the free column once the chunks around it are lit.
    WorldSpawnTrip,
}

/// A committed move still waiting for the guest body tick. The exact endpoints let an
/// anticheat correction retain the part of the queue that ends at its trusted position.
pub struct GuestMove {
    pub from: [f64; 3],
    pub to: [f64; 3],
    pub on_ground: bool,
    /// The packet's `horizontalCollision` claim (flags bit 1), for the server
    /// body's `setOnGroundWithMovement`.
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub vertical_collision_below: bool,
    pub rests_on_ground: bool,
    pub boundary: Option<MoveBoundary>,
}

impl GuestMove {
    pub fn delta(&self) -> [f64; 3] {
        std::array::from_fn(|axis| self.to[axis] - self.from[axis])
    }
}

#[derive(Default)]
pub(super) struct MoveOrigin {
    pub(super) boundary: Option<MoveBoundary>,
    pub(super) teleport: i32,
    pub(super) horizontal_collision: bool,
    pub(super) vertical_collision: bool,
    pub(super) vertical_collision_below: bool,
    pub(super) rests_on_ground: bool,
}

/// Detailed position and damage logs are for isolated movement diagnostics only.
pub fn trace_movement() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("HORIZON_TRACE_MOVEMENT").is_some_and(|v| v == "1"))
}

/// The server's distances, as a client was told them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Distances {
    /// The view distance, which the client's own is held to.
    pub view: i32,
    /// The chunk radius: the view, or the far ring's.
    pub radius: i32,
    pub simulation: i32,
}

/// A movement baseline changes at a collision or teleport boundary. The revision lets a
/// completed tick detect whether another movement has already replaced its last report.
#[derive(Default)]
pub(super) struct MovementHistory {
    pub(super) origin: MoveOrigin,
    pub(super) boundary: Option<(MoveBoundary, [f64; 3])>,
    revision: u32,
}

/// The body state a player's file keeps that lives on `PlayerMotion`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedBody {
    pub fire_ticks: i32,
    pub air: i32,
    pub fall_distance: f64,
    /// `Motion`: the delta movement, blocks a tick.
    pub velocity: [f64; 3],
    /// `foodExhaustionLevel` and `foodTickTimer` (FoodData); the food level
    /// and saturation live on the guest.
    pub food_exhaustion: f32,
    pub food_tick_timer: i32,
    /// `HurtTime`: ticks left of the last hit's red flash.
    pub hurt_time: i32,
    /// `TicksFrozen`: the time spent in powder snow.
    pub ticks_frozen: i32,
    /// `Entity.tickCount`: lived ticks of the player body (carried in memory
    /// across swaps; defaults to 0 when loaded from a player file).
    pub tick_count: i32,
    /// `NoGravity`: the body never falls (`LivingEntity.getDefaultGravity`).
    pub no_gravity: bool,
    /// `Invulnerable` and its `invulnerableTime` window (arismoko/horizon#916), the same
    /// tags the host's own save keeps.
    pub invulnerable: bool,
    pub invulnerable_time: i32,
    /// `current_impulse_context_reset_grace_time` and `current_explosion_impact_pos`
    /// (LivingEntity): a wind charge's launch goes on measuring its fall from the
    /// impact point after a rejoin.
    pub impulse: horizon_world::living_fall::ImpulseContext,
    /// `spawn_extra_particles_on_fall` (ServerPlayer): the explosion-impact
    /// launch still throws its extra particles on the landing after a rejoin.
    pub spawn_extra_particles_on_fall: bool,
}

struct Displacement {
    sequence: u64,
    sent: u64,
    delta: [f64; 3],
}

/// The ordered play stream acknowledges only its front translation. Travel invalidates
/// outstanding translations, but never recycles this connection's sequence numbers.
#[derive(Default)]
pub(super) struct Displacements {
    sequence: u64,
    pending: VecDeque<Displacement>,
}

pub struct Guest {
    /// Identity generation and journal binding
    pub residency: crate::join_seq::residency::member::Member,
    pub kind: GuestKind,
    /// Simulation choices of a connectionless player. Never changes network membership.
    pub fake_presence: mod_api::FakePlayerPresence,
    pub conn: u32,
    /// The client's address (IP bans, `list`).
    pub address: std::net::SocketAddr,
    /// The hub tick of the player's last action (ServerPlayer.lastActionTime),
    /// for player-idle-timeout.
    pub last_action_tick: u64,
    /// The next ClientboundPlayerChatPacket.globalIndex for this connection.
    pub chat_index: i32,
    /// Secure chat (ServerGamePacketListenerImpl): the player's message
    /// chain, keyed once it sends a chat session; the messages its
    /// acknowledgements cover; the signatures its client caches.
    pub chain: horizon_protocol::secure_chat::Chain,
    pub last_seen: horizon_protocol::secure_chat::LastSeenValidator,
    pub signatures: horizon_protocol::secure_chat::SignatureCache,
    /// The message command (`/say`, `/me`, `/msg`) this player's packet left
    /// for the hub to send (`super::hub::chat::PendingChat`).
    pub chat: Option<super::hub::chat::PendingChat>,
    /// The hub tick the player was placed on: chunks go out from the tick
    /// after next, behind the first doTick's packets, as vanilla's do.
    pub placed_at: u64,
    /// The hub tick the guest entered its level (a join or a level change): `player_move` does not
    /// hear the tick after it.
    pub level_entered: u64,
    /// The last location a movement report was heard at, or a server-side teleport sent the player
    /// to (position, `[yaw, pitch]`): what `player_move` compares reports with and reports as `from`.
    /// It is kept apart from the accepted position and may differ from it.
    pub last_reported: ([f64; 3], [f32; 2]),
    /// The chunk cache centre placeNewPlayer already sent.
    pub center_sent: Option<(i32, i32)>,
    /// Why the connection closed (the console's "lost connection").
    pub left_reason: String,
    pub(super) logout_guard: Option<Arc<super::Logout>>,
    /// A validated movement report the mods have not ruled on yet (`player_move`).
    pub pending_move: Option<super::hub::PendingMove>,
    /// Server translations the client has not echoed on the ordered play stream.
    pub(super) displacements: Displacements,
    /// Validated movement packets waiting to be told to `player_move_packet`, oldest first, and
    /// the hub tick with how many were told in it (the per-tick budget, `MOVE_PACKET_BUDGET`).
    pub move_packet_queue: VecDeque<super::hub::MovePacket>,
    pub move_packets_told: (u64, usize),
    /// A disconnect was started ([`Guest::begin_disconnect`]); the connection closes when the
    /// server next polls it, and until then no other disconnect is sent.
    pub disconnect_pending: bool,
    /// The mods are hearing `player_leaving` for this guest right now; a disconnect asked for
    /// inside the hook is refused, as one is while [`Guest::disconnect_pending`].
    pub leaving: bool,
    /// A mod's personal sidebar is on this client (`Game::native_sidebar`); it is gone with the
    /// connection.
    pub personal_sidebar: bool,
    /// The number of the last personal sidebar sent or taken away, 0 before the first
    /// (`Game::sidebar_send`).
    pub personal_sidebar_number: u64,
    /// A mod's one-shot sidebar objective is on this client (`Game::native_send_sidebar`),
    /// apart from the personal one; it is gone with the connection.
    pub sent_sidebar_exists: bool,
    /// As `personal_sidebar_number`, of the one-shot sidebar.
    pub sent_sidebar_number: u64,
    /// The one-shot sidebar uses slot 1 or is waiting for the managed sidebar to clear.
    /// A world write to slot 1 ends that claim without removing the objective.
    pub sent_sidebar_claims_slot: bool,
    /// The display slots whose per-viewer objective (`set_display_score`) this client already holds,
    /// each with the holders that have a score on it.
    /// It follows the connection across a hub hand-off and is gone when the connection ends.
    pub display_objectives: crate::fast_hash::FxHashMap<u8, crate::fast_hash::FxHashSet<String>>,
    pub uuid: u128,
    pub name: String,
    /// The properties the player logged in with (`ServerPlayer.getGameProfile`).
    pub properties: Vec<horizon_protocol::packets::login::Property>,
    /// The properties a native mod set (`player_set_profile_property`): overrides by name over the login
    /// ones in what is published (the player list, the profile lookups), never in `properties` itself.
    pub profile_overrides: Vec<horizon_protocol::packets::login::Property>,
    /// The name other clients' player list gives the player (`player_set_profile_name`), in place
    /// of `name`; nothing else reads it.
    pub profile_name: Option<String>,
    /// The entity the player's camera was last set to (`player_set_camera_entity`), by UUID: None for their own.
    /// The camera is only ever sent as a packet, so a client that lost the entity (it was shown again as another
    /// type) is sent the camera again once it has the entity back.
    pub camera_target: Option<u128>,
    pub entity_id: i32,
    pub sender: PlayerSender,
    pub latency: Arc<AtomicI32>,
    /// EWMA latency jitter in milliseconds (updated from `latency` deltas).
    pub jitter_ms: u16,
    pub(super) last_latency_ms: i32,
    pub info: ClientInformation,
    pub brand: String,
    pub recipe_sync: super::recipes::PlayerRecipeSync,
    /// The chunk radius this client is sent.
    pub view_distance: i32,
    /// The server's distances this client knows, from Login on: how a hub that takes the player over sees that
    /// they changed on the way.
    pub(super) distances_told: Option<Distances>,
    pub position: [f64; 3],
    /// Where the player's chunk tickets stay while they are not at `position`.
    /// `None`: they are at `position`'s chunk. `Some(chunk)`: a teleport sent
    /// the player away and they are still at the chunk it left. The hold ends (back to `None`) at
    /// an accepted move or teleport ack, a passenger or vehicle move, a camera change, a placement.
    pub held_ticket_chunk: Option<(i32, i32)>,
    /// A mod's view centre for this player (`PlayerRef::set_view_center`): the chunk their chunk
    /// tracking follows in place of their own, in their own level, without moving them. `None`:
    /// their own chunk, as in vanilla. Ends at a respawn, a level change and when they leave.
    pub view_center: Option<(i32, i32)>,
    pub previous_position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    /// `LivingEntity.yBodyRot`: the server player's stored body yaw.
    pub body_yaw: f32,
    pub on_ground: bool,
    /// `Entity.horizontalCollision` from the last accepted move packet or server move.
    pub horizontal_collision: bool,
    /// `Entity.verticalCollision` from the last accepted move that checked vertical motion.
    pub vertical_collision: bool,
    /// `Entity.verticalCollisionBelow` from the last accepted move that checked vertical motion.
    pub vertical_collision_below: bool,
    pub game_mode: i32,
    /// `previousPlayerGameType`: the mode left last, which the game mode
    /// switcher goes back to; none until the mode first changes.
    pub previous_game_mode: Option<i32>,
    /// The permission level (0 none, 2 game masters, 4 owners).
    pub permission: u8,
    /// `ServerPlayer.requestedDebugSubscriptions`: the debug subscription
    /// registry ids this connection asked for (deduped, request order).
    /// See `Hub::debug_subscriptions` for the permission-gated view
    /// vanilla's emitters read.
    pub debug_subscriptions: Vec<i32>,
    pub sneaking: bool,
    /// The last `ServerboundPlayerInputPacket` flags (forward 1, backward 2,
    /// left 4, right 8, jump 16, shift 32, sprint 64).
    pub input: u8,
    /// The boat or minecart the player rides (`Entity.getVehicle`).
    pub vehicle: Option<u32>,
    /// The player's place in its vehicle's `getPassengers`, from `Game::boarding_order`, beside
    /// the mobs' `vehicle_order`: the lowest goes first, so the smallest among a boat's players
    /// is its controlling rider (`getControllingPassenger`).
    pub vehicle_order: i64,
    /// `ServerGamePacketListenerImpl.lastGoodX/Y/Z` of the vehicle it controls.
    pub vehicle_good: Option<[f64; 3]>,
    /// `lastVehicle` and `vehicleFirstGoodX/Y/Z`: the vehicle it controlled at this server tick and
    /// where that was, which every move until the next tick is measured from for the speed limit.
    pub vehicle_first_good: Option<(u32, [f64; 3])>,
    /// The last vehicle the player sat on top of (no mob, boat or minecart) and how high it was,
    /// which sets them down once it is removed.
    pub seat_y: Option<(u32, f64)>,
    pub sprinting: bool,
    pub fall_flying: bool,
    pub sleeping: bool,
    /// `LivingEntity.DATA_LIVING_ENTITY_FLAGS`: 1 while using an item, 2 if
    /// it is in the off hand.
    pub living_flags: i8,
    /// `LivingEntity.DATA_ARROW_COUNT_ID` and `DATA_STINGER_COUNT_ID`.
    pub stuck: (i32, i32),
    /// `Player.DATA_SHOULDER_PARROT_LEFT` and `_RIGHT`: the parrots' variants.
    pub shoulders: [Option<i32>; 2],
    /// The bed (its head) the player sleeps in (`LivingEntity.getSleepingPos`),
    /// `Player.sleepCounter`, and the bed last told to the player itself.
    pub bed: Option<[i32; 3]>,
    pub woke_from: Option<[i32; 3]>,
    pub sleep_timer: u32,
    pub sent_bed: Option<[i32; 3]>,
    /// Where the player respawns (a bed's spot; `ServerPlayer.respawnConfig`),
    /// None for the world spawn.
    pub spawn: Option<[f64; 3]>,
    /// A block-resolved personal respawn point: its dimension, block, yaw,
    /// pitch and whether it is forced, as the player's save keeps it
    /// (`respawn`).
    pub respawn_elsewhere: Option<(String, [i32; 3], f32, f32, bool)>,
    /// Pending ClientboundPlayerPositionPacket id; movement is ignored until
    /// the client accepts it (ServerGamePacketListenerImpl.awaitingPositionFromClient).
    pub awaiting_teleport: Option<(i32, [f64; 3])>,
    /// The first tick-end `Ping` sent strictly *after* the currently awaited
    /// `Clientbound::PlayerPosition` packet. Over FIFO TCP, clients process `Ping` in
    /// order after `PlayerPosition`; until `record.seen() >= Some(barrier)`, the teleport
    /// has not round-tripped yet and resending with a rotated id would livelock it.
    pub teleport_barrier_ping: Option<u64>,
    /// Whether a teleport was awaited when each `UseItemOn` still in the game's queue was read: the acceptance behind
    /// it in the same batch clears `awaiting_teleport` before the game handles the use, which vanilla judges in
    /// packet order (`handleUseItemOn`).
    pub use_on_waits: VecDeque<bool>,
    /// The answer for the `UseItemOn` being handled now, taken from `use_on_waits` (None for a use no packet made).
    pub use_on_waiting: Option<bool>,
    /// The server tick a mod's block took this player's click in, until the client's tick ends:
    /// what the client still sends of that click, which it thought passed, does nothing.
    pub click_taken: Option<u64>,
    /// The teleport awaited keeps the player's motion (`Hub::teleport_keeping_motion`).
    pub awaiting_keeps_motion: bool,
    /// Through a portal, until `LanHub::land` gives the client its position:
    /// the moves it sent from the old level are ignored, as they would be
    /// while it had a teleport to accept.
    pub landing: bool,
    /// The destination is loading but the credits player still has the old
    /// client level. Send its Respawn only once the final point is known.
    pub credits_pending: bool,
    /// `landing` was set by a `tp` hold waiting for chunks (`Game::hold_for_chunks`), not by a portal.
    pub tp_held: bool,
    pub teleport_counter: i32,
    /// `ServerPlayer.getCamera() != this`.
    pub watching: bool,
    /// A mod's weather for this player alone (`Player#setPlayerWeather`): the rain and thunder
    /// levels its client is sent, in place of the level's own, until a mod clears it or the
    /// player changes level.
    pub weather_override: Option<(f32, f32)>,
    /// A mod's time for this player alone (`Player#setPlayerTime`): the ticks its client's day
    /// clock is set to and whether they are an offset to the level's clock (`true`) or a fixed
    /// time (`false`, the clock stands still).
    pub time_override: Option<(i64, bool)>,
    /// The hub tick the pending teleport was (re)sent on (awaitingTeleportTime).
    pub teleport_tick: u64,
    /// Where the player was when this tick's packets began (firstGoodX/Y/Z),
    /// for the moved-too-quickly check.
    pub first_good: [f64; 3],
    /// Position moves received in all and by the start of this tick
    /// (receivedMovePacketCount, knownMovePacketCount).
    pub received_moves: i32,
    pub known_moves: i32,
    /// The last accepted move left the player hovering over air
    /// (`clientIsFloating`), and the ticks it has (`aboveGroundTickCount`).
    pub client_is_floating: bool,
    pub above_ground_ticks: i32,
    /// The last accepted move hovered where the client can't fall yet (`Hub::hover_excused`): it
    /// floats once that deadline passes, with no new move needed.
    pub hover_excused: bool,
    /// The last hub tick a mod's hold (`Hub::hold_up`) counts in.
    pub held_up_until: Option<u64>,
    /// The same for the vehicle the player drives (`clientVehicleIsFloating`,
    /// `aboveGroundVehicleTickCount`), with that vehicle's gravity
    /// (`getMaximumFlyingTicks(lastVehicle)`) and whether its last accepted
    /// move came down onto something (`verticalCollisionBelow`).
    pub vehicle_floating: bool,
    pub above_ground_vehicle_ticks: i32,
    pub vehicle_gravity: f64,
    pub vehicle_rests: bool,
    /// `Entity.verticalCollisionBelow` of the player's own body: its last
    /// accepted move came down onto something.
    pub rests_on_ground: bool,
    /// `ServerGamePacketListenerImpl.lastSupportedBlocksSend`: the connection
    /// tick the blocks under the player were last force-sent.
    pub support_blocks_sent: u64,
    /// What it was told of the blocks under its ground claims the server didn't believe
    /// (`Hub::send_blocks_under_claim`).
    pub(in crate::lan) claim_blocks: super::hub::ghost_blocks::ClaimBlocks,
    /// A position move arrived since the client's last ClientTickEnd
    /// (receivedPositionThisTick): a second one is a protocol error.
    pub position_this_tick: bool,
    /// A move reached the player since its last ClientTickEnd
    /// (`receivedMovementThisTick`): its own position packet, or the one its
    /// vehicle drove (`handleMoveVehicle` → `handlePlayerKnownMovement`, which
    /// a rider's `known_movement` comes from: a rider sends no position of its
    /// own). Without one, `handleClientTickEnd` zeroes `known_movement`.
    pub movement_this_tick: bool,
    /// Violation levels and the checks' state (the anticheat, when on).
    pub anticheat: horizon_anticheat::Player,
    /// Piston moves under this rider, allocated only on a lift.
    pub(super) lift: Option<Box<super::lifts::Lift>>,
    /// The client ticks the movement prediction plays again (only while it records).
    pub record: Option<Box<Record>>,
    /// Sprinting as the client's own commands left it (ServerboundPlayerCommandPacket's
    /// START_SPRINTING and STOP_SPRINTING: LocalPlayer.wasSprinting), which the record's ticks take.
    /// Not the server's player: a hit with extra knockback stops its sprint
    /// (Player.causeExtraKnockback), the client's own `Player.attack` doesn't (a mob's `hurtClient`
    /// is false), and once the server's flag reaches it LocalPlayer.aiStep starts the sprint again
    /// while the sprint key is held, with nothing to say: wasSprinting never changed.
    pub client_sprinting: bool,
    /// The movement prediction's replay of the client's own moves (only while it runs).
    pub replay: Option<Box<super::prediction::Replay>>,
    /// A Riptide trident the client raised, as its last use packet told, and a launch its
    /// release may have made (`lan::prediction::launch`): what the replay excuses of it.
    pub riptide_charge: Option<super::prediction::launch::Charge>,
    pub riptide_launch: Option<super::prediction::launch::Told>,
    /// The hand of the client's last item use the hub heard (ServerboundUseItemPacket; true for
    /// the off hand), until it let go: another item in that hand stops it on the client.
    pub heard_use: Option<bool>,
    /// The server ticks its last item use and its last release were heard on, for the log.
    pub use_heard: Option<u64>,
    pub release_heard: Option<u64>,
    /// What the server sent this tick that changes how the client moves, each with what it left
    /// the client with (only while it records).
    pub changes: std::sync::Mutex<Vec<(Change, Option<Worn>)>>,
    /// The pings sent to it that its client has not answered (`player_pong` hears only those).
    pub pings: std::sync::Mutex<super::ping_ledger::PingLedger>,
    /// A Login or Respawn went out since the anticheat's `packets` last looked: the client's player is new.
    pub new_player: std::sync::atomic::AtomicBool,
    /// It accepted a move since the last entity range checks
    /// (ServerChunkCache.move), which then check all of its pairs again.
    pub moved: bool,
    /// Its client's player list (`Hub::sync_tab_list`).
    pub(super) tab: super::hub::TabState,
    /// The client finished loading terrain (ServerboundPlayerLoadedPacket).
    pub loaded: bool,
    /// Since it joined or respawned, the client hasn't said it loaded the level
    /// (ServerboundPlayerLoadedPacket): it may still be on its loading screen, where it doesn't
    /// move, even once the server stops waiting for it (`load_timeout`).
    pub loading: bool,
    /// Ticks left before the server stops waiting for that packet
    /// (ServerGamePacketListenerImpl.clientLoadedTimeoutTimer): 60 at join and
    /// after a respawn, 0 once it comes.
    pub load_timeout: u8,
    pub(super) restart_grace: Option<std::sync::Arc<super::restart::Grace>>,
    /// The hub tick until which `loading` excuses a hovering move from floating: set at a join and
    /// a respawn, and moved by nothing else.
    pub loading_exempt_until: u64,
    /// The hub tick until which a hovering move into a chunk the client wasn't sent isn't floating:
    /// set by a server teleport and a respawn, never by a move or a chunk acknowledgement.
    pub unsent_exempt_until: u64,
    // Chunks.
    pub center: Option<(i32, i32)>,
    pub sent_chunks: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// Sent as far-ring columns and needing a near snapshot on promotion.
    pub far_sent_chunks: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// The sent columns that went as a reference (`lan::chunk_ref`), with its hash: each may be
    /// missed once.
    pub referenced: crate::fast_hash::FxHashMap<(i32, i32), u64>,
    /// The near chunks the mods were told this player watches
    /// (`lan::chunk_watch`); empty while no mod listens.
    pub watched: crate::fast_hash::FxHashSet<(i32, i32)>,
    pub chunk_queue: Vec<(i32, i32)>,
    /// The queue has run empty once since the player joined: every chunk of its view was sent.
    pub view_sent: bool,
    /// The far ring's chunks still to send, past the view distance (`lan::far`), closest first.
    pub far_queue: Vec<(i32, i32)>,
    /// Where the bounded far-ring scan resumes; reset when the view changes.
    pub far_cursor: usize,
    /// First far column waiting for a read slot or its result.
    pub far_retry: Option<usize>,
    /// A far column was turned away at encode time by the shared body budget: the next far
    /// scan starts at the cursor and leaves `far_retry` for the scan after, so a rejected
    /// column cannot starve the columns behind it.
    pub far_retry_deferred: bool,
    /// PlayerChunkSender: batches sent but not yet acknowledged, how many
    /// may be (1 until the client's first acknowledgement, then up to 10), the
    /// rate the client asks for and the chunks the next batch may hold.
    pub unacknowledged: u32,
    pub max_unacknowledged: u32,
    pub chunks_per_tick: f32,
    pub batch_quota: f32,
    /// Batches still unacknowledged from before the last view jump: their
    /// acknowledgements grow neither the rate nor the window.
    pub stale_batches: u32,
    /// Whether at least one chunk batch has been sent to this guest since login.
    pub first_batch_sent: bool,
    /// Observed baseline unanswered-ping floor for this connection (distinguishes
    /// naturally high RTT from queue buildup caused by chunk bursts).
    pub chunk_baseline_pings: Option<u64>,
    /// Hub tick when `chunk_baseline_pings` last relaxed upward.
    pub chunk_baseline_tick: u64,
    /// A mod's boxes of its level in which the level's blocks don't stop it (arismoko/horizon#3717): its moves
    /// are checked through them, and its body takes them at each turn. Not saved.
    pub collision_exclusions: horizon_world::collision_exclusions::CollisionExclusions,
    // Entities.
    pub tracker: Tracker,
    // Player state the gameplay code reads and writes.
    pub motion: Option<Box<PlayerMotion>>,
    /// What the player's file says of the body (`Entity.load`: fire, air, fall distance), for its first.
    pub loaded_body: Option<SavedBody>,
    /// The attribute list a body hands to the next (`ServerPlayer.restoreFrom`,
    /// `PlayerMotion::carried_attributes`) until it exists: a set scale stays through a respawn (#3684).
    pub carried_attributes: Option<horizon_core::nbt::Tag>,
    /// The accepted hit follows the same living body through a full teleport restore.
    pub carried_hit: Option<std::sync::Arc<crate::health::AcceptedHit>>,
    /// `Entity.tickCount` across a trip to another level (`ServerPlayer.teleport` keeps the object).
    pub carried_ticks: Option<i32>,
    /// `Entity.isNoGravity` across a trip to another level: the flag follows
    /// the same living body, as `carried_ticks` does.
    pub carried_no_gravity: bool,
    /// The food exhaustion and timer that body had (`FoodData`).
    pub carried_hunger: Option<(f32, i32)>,
    /// The `hurtTime` that body had.
    pub carried_hurt_time: i32,
    /// The vehicle the player's file names (`saveParentVehicle`'s "RootVehicle"), for the next login.
    pub saved_vehicle: Option<[i32; 4]>,
    /// Server ticks `saved_vehicle` has waited, the guest ready to ride, for its vehicle to be in the world.
    pub saved_vehicle_waited: u32,
    /// The hurt and attack logs of the body it had before it respawned,
    /// until the new body takes them over (the control socket's `hurtlog`
    /// reads across a death).
    pub logs_kept: Option<(
        Vec<crate::health::HurtRecord>,
        Vec<crate::health::AttackRecord>,
    )>,
    /// The 36 inventory slots (hotbar first), armor (head..feet) and off hand.
    pub inventory: Vec<Option<ItemStack>>,
    pub armor: [Option<ItemStack>; 4],
    /// Equipment as of this player's last `collectEquipmentChanges` look;
    /// swapped with `armor` so each player compares against their own
    /// snapshot. In `EquipmentSlot` order.
    pub location_equipment: [Option<ItemStack>; 8],
    /// A spectator exit owes the worn equipment one location-changed run
    /// (`Game::force_location_effects`); swapped the same way.
    pub force_location_effects: bool,
    pub offhand: Option<ItemStack>,
    /// `EquipmentSlot.BODY` and `SADDLE`, kept and saved like `Game::equipment`.
    pub equipment: horizon_items::equipment::Equipment,
    /// Converted tracking stacks, invalidated when their full source stack changes.
    pub equipment_cache: super::equipment_cache::EquipmentCache,
    pub selected: usize,
    pub carried: Option<ItemStack>,
    /// The inventory was full when quarantine prevented dropping this cursor.
    pub retained_cursor: bool,
    /// Held inputs from closed menus waiting for an empty inventory slot.
    pub retained_inputs: Vec<ItemStack>,
    pub provenance_print: u64,
    pub provenance_observation: Option<std::sync::Arc<()>>,
    /// The inventory menu's crafting grid (2x2) and its result
    /// (`InventoryMenu.craftSlots`, `resultSlots`), which the game computes.
    pub craft_grid: [Option<ItemStack>; 4],
    pub craft_result: Option<ItemStack>,
    /// The ender chest inventory (`PlayerEnderChestContainer`, 27 slots).
    pub ender_items: Vec<Option<ItemStack>>,
    /// What a native mod's menu shows (`Slots::Native`), while one is open.
    pub native_menu: Vec<Option<ItemStack>>,
    /// Slot by slot, a count that menu shows in place of the stack's own, kept with the
    /// stack it was set over. Only the packet carries it; see [`super::containers::MenuIcons`].
    pub native_menu_counts: Vec<Option<(ItemStack, u32)>>,
    pub health: f32,
    /// The saved `AbsorptionAmount`, until the player's first body on the
    /// server takes it (the body holds the live amount).
    pub saved_absorption: Option<f32>,
    pub food: i32,
    pub saturation: f32,
    pub xp_level: i32,
    pub xp_progress: f32,
    pub xp_total: i32,
    pub score: i32,
    /// `Player.enchantmentSeed` (the enchanting table's offers).
    pub xp_seed: i32,
    /// Active status effects (`LivingEntity.activeEffects`).
    pub effects: crate::effects::PlayerEffects,
    /// The swirls of `effects` as the native mods left them
    /// (`effect_particle_modification`), while one listens.
    pub modified_effect_particles: Option<crate::effects::ModifiedEffectParticles>,
    /// What the client was told of each effect: id, amplifier, flags, and
    /// the duration and `effects.tick_count` at the time, so a duration that
    /// only counted down is not sent again (`ServerPlayer.onEffectUpdated`).
    pub sent_effects: Vec<SentEffect>,
    /// What the client was last told of each boss bar (`ClientboundBossEventPacket`),
    /// keyed by bar UUID. Lives on the guest so region handoffs, splits, merges,
    /// landings, portals, and teleports carry exact client HUD state.
    pub sent_boss_bars: std::collections::HashMap<u128, SentBossBar>,
    /// The living vehicle whose effects the client was told (`ServerPlayer.startRiding`,
    /// `LivingEntity.sendEffectToPassengers`), and each effect as last seen there
    /// (`Hub::sync_vehicle_effects`).
    pub vehicle_effects: Option<(u32, Vec<SentEffect>)>,
    /// What the client believes the inventory menu holds (for change detection).
    pub menu_sent: Vec<Option<ItemStack>>,
    /// `AbstractContainerMenu.lastSentCarried`: the carried stack the
    /// client was last told, `None` until the first tell. Seeded with the
    /// empty stack a fresh client starts with.
    pub sent_carried: Option<Option<ItemStack>>,
    pub menu_state: i32,
    /// `lastSentHealth`, `lastSentFood` and `lastFoodSaturationZero`.
    pub sent_health: Option<(f32, i32, bool)>,
    /// The exhaustion the player's client was last sent on `horizon:exhaustion_sync`.
    /// `None` until the first send, and again after a respawn, dimension change or reconnect.
    pub sent_exhaustion: Option<f32>,
    pub sent_xp: Option<(f32, i32, i32)>,
    /// The score (`Player.DATA_SCORE_ID`) the player's client was last sent.
    pub sent_score: i32,
    /// The air supply and absorption the player's client was last sent
    /// (Entity.DATA_AIR_SUPPLY_ID, Player.DATA_PLAYER_ABSORPTION_ID); their
    /// defaults until either changes.
    pub sent_air: (i32, f32),
    pub sent_frozen: i32,
    /// `Entity.DATA_NO_GRAVITY_ID` the player's client was last sent about itself.
    pub sent_no_gravity: bool,
    /// The shared flags (Entity.DATA_SHARED_FLAGS_ID) the player's client was
    /// last sent about itself.
    pub sent_shared: i8,
    /// The [`Guest::living_flags`] its own client was last told. None: it is to be told again
    /// whatever they are, as after a finished use (entity event 9), which ends any use the client
    /// has started since.
    pub sent_living: Option<i8>,
    /// `updateFallFlying` ended the glide this tick. Vanilla's ServerPlayer.doTick ends it after the level tick's
    /// ServerEntity.sendChanges, so the cleared flag reaches the client with the next tick's data: a landing glide
    /// lasts one more tick on its ground, and a jump then keeps the speed (the elytra hop).
    pub glide_end_unsent: bool,
    /// Ticks left in which the prediction replay excuses the moves after a glide ended on a
    /// landing the server saw (`glide_support`; `GLIDE_LANDING` from `end_glide`): the client
    /// glides on until the server's flag reaches it.
    pub glide_landing: u8,
    /// The last accepted move of the glide claimed the ground where the server's collision finds
    /// the player supported (`Hub::supported`): a landing, as the server sees it.
    pub glide_support: bool,
    /// Pose last delivered to this player's own entity data, initially Standing.
    pub sent_pose: Pose,
    /// Avatar.DATA_PLAYER_MAIN_HAND last sent to this player's own entity data, RIGHT (1) first.
    pub sent_main_hand: i32,
    /// The skin parts (Avatar.DATA_PLAYER_MODE_CUSTOMISATION) last delivered to
    /// this player's own entity data, initially 0: the bits the client's own model
    /// shows, which its player starts at (no layer) until the server sends them.
    pub sent_skin: u8,
    /// The shoulder parrots (Player.DATA_SHOULDER_PARROT_LEFT and _RIGHT) the
    /// player's client was last sent about itself.
    pub sent_shoulders: [Option<i32>; 2],
    /// The arrows and stingers (`DATA_ARROW_COUNT_ID`, `DATA_STINGER_COUNT_ID`)
    /// the player's client was last sent about itself.
    pub sent_stuck: (i32, i32),
    /// Where the player last died (Player.lastDeathLocation), sent with the respawn.
    pub last_death: Option<(String, [i32; 3])>,
    /// The last action sequence to acknowledge at the next tick (-1: none).
    pub ack_up_to: std::cell::Cell<i32>,
    /// The blocks this client was told it got wrong since the last tick (`send_block_correction`).
    /// Their block entities are sent after the acknowledgement. Each is of the level named: one
    /// left over when the player changes level is not the new level's block.
    pub corrected_blocks: std::cell::RefCell<Vec<(horizon_core::LevelName, [i32; 3])>>,
    /// The locator bar's `waypoint_transmit_range` and `waypoint_receive_range` of the body (None each
    /// without the attribute), as read when its attributes had the revision given
    /// (`lan_waypoints::guest_waypoint_attributes`).
    pub waypoint_ranges: std::cell::Cell<Option<(u64, [Option<f64>; 2])>>,
    /// `LivingEntity.locatorBarIcon`: travels with this player between region owners.
    pub waypoint_icon: super::waypoints::Icon,
    pub sent_selected: usize,
    /// Packets waiting for the player's next turn, and their bytes on the wire.
    pub inbox: VecDeque<InboxItem>,
    /// The player's chat session and the chat after it, in order, while the services' keys that
    /// check the session are still being fetched, or behind a signed command the game has yet to
    /// run (`Hub::hold_chat`).
    pub(super) chat_waits: VecDeque<InboxItem>,
    pub joined_tick: u64,
    /// What sent this guest back, and how often (diagnostics, `lan::pullback`).
    pub(super) pullbacks: super::pullback::Tally,
    pub ticks: u64,
    /// Moves accepted since the last body tick, for each packet's fall check.
    pub moves: Vec<GuestMove>,
    /// Moves before the latest teleport still need their per-packet fall checks, but
    /// `Entity.teleportSetPosition` cleared them from the body's block contact history.
    pub moves_before_teleport: usize,
    /// Whether the guest was on the ground before the first of `moves`.
    pub moves_from_ground: bool,
    /// The bursts that reached the guest's body after `moves`, which vanilla has checked by then
    /// (`handlePlayerPositionChange`): whether each was a wind charge's, and where. They count
    /// once the moves are checked.
    pub bursts_after_moves: Vec<(bool, Vec3)>,
    pub(super) movement: MovementHistory,
    /// `ServerPlayer.lastKnownClientMovement`: the last move accepted from
    /// their client, zero after a client tick without one.
    pub known_movement: [f64; 3],
    pub dead: bool,
    /// A cancelled die at non-positive health belongs to this body, across full restores.
    pub death_canceled: bool,
    /// What the game that owns the ground the player stands on does at the start of its next tick: a respawn
    /// that waits for the world spawn's chunks is set up there, in whichever region ends up holding the player
    /// (a split, a merge or a hand-off may move them before then).
    pub after_arrival: Option<AfterArrival>,
    /// What the client sent behind the packet that took the player out of their last game: the game that holds
    /// them now does it, before anything newer of theirs.
    pub unhandled: Vec<super::hub::HostEvent>,
    /// `LivingEntity.deathTime`: ticks since the guest died.
    pub death_time: u32,
    /// The player record is materialized for gameplay and handle lookup.
    /// Network guests reach this state after placeNewPlayer; fake actors do not
    /// log in. Online iterators must also check `participates_online`.
    pub placed: bool,
    /// The hand-over a proxy started by exporting it with `freeze`
    /// (`arrivals::Handover`): while it lasts, what it sends other than its
    /// acknowledgements is not acted on, and every export answers with the
    /// same record. It ends after `[transfer]`'s `max_freeze_seconds`.
    pub handover: Option<super::arrivals::Handover>,
    /// Its login started while a proxy said it would arrive from another
    /// server, and used that expectation up (`player-expect`).
    pub expected: bool,
    /// A player arriving from another server (`arrivals`): connected and
    /// receiving the world, but not placed, so no one else sees, hears or
    /// hurts it until the hand-over finishes.
    pub held: bool,
    /// Its areas in any level and the other levels its client views (arismoko/horizon#3716): apart from what
    /// makes it one of a level's players (`placed_in`, `watches_level`).
    pub viewed: super::viewed_levels::Viewed,
    /// The hub tick at which it was held, to drop it if its hand-over never comes.
    pub held_since: u64,
    /// A held player whose record has been applied but that is not yet let into the world
    /// (`player-import` with `"place": false`): `player-confirm` places it, `player-drop` removes it.
    pub imported: bool,
    /// Whether the others are told when it is placed, as the import asked.
    pub arrival_announce: bool,
    /// The hand-over its record came with (`player-import`): `player-confirm` and
    /// `player-drop` name it, and another hand-over's record is not taken.
    pub arrival_handover: Option<u128>,
    /// The import of that hand-over moved the view to another chunk (`recentered` in its reply),
    /// kept so a retried import or a confirm after it answers the same.
    pub arrival_recentered: bool,
    /// Leaving for another server (`player-release moved`) without the "left the
    /// game" line.
    pub quiet_leave: bool,
    /// Taken out of the world because a proxy moved it to another server: the game
    /// saves neither its player file nor its records, since the other server has the
    /// player now.
    pub released: bool,
    /// The hand-overs of this player that were started (`player-export ... freeze`) and not
    /// settled by a release. One outlives its freeze, which runs out on its own: the destination
    /// may have committed in the meantime, so while any is unsettled the mods' `player_leaving`
    /// is not heard for them. A successful `abort` settles its own hand-over only.
    pub transfer_unresolved: Vec<u128>,
    /// Root command names the mods took out of this player's command tree
    /// (`native_player_commands_sent`); their tree is sent without them.
    pub hidden_commands: Vec<String>,
    /// Command paths a permission node refuses this player (`native_player_commands_sent`'s
    /// gated usages): the path's executable end is left out of their tree, and a branch with
    /// nothing else under it with it. Each path is the node names from the root.
    pub hidden_command_paths: Vec<Vec<String>>,
    /// `Player.getAbilities`: set from the game mode when it changes, and
    /// written by server mods. Saved with the player.
    pub abilities: super::abilities::PlayerAbilities,
    /// The level the player is in (`ServerPlayer.level().dimension()`): the
    /// hub's level passes only reach the players in theirs.
    /// Interned (`horizon_core::LevelName`): it reads as a `str`, and comparing two players' levels
    /// compares two ids, not two heap strings, on the per-player passes of a crowd.
    pub dimension: horizon_core::LevelName,
    /// The open block container, if any.
    pub menu: Option<super::menu::Menu>,
    pub next_window: i32,
    /// Identity of the current menu, distinct even when a window id is reused.
    pub menu_generation: u64,
    /// An unfinished drag in the inventory menu.
    pub drag: Option<(u8, Vec<usize>)>,
    /// The compound this player was loaded from, for fields Horizon does not model.
    pub saved: Option<horizon_core::nbt::Tag>,
    /// `ServerPlayer.wardenSpawnTracker`: the player's own warning level toward
    /// a warden, saved with them as `warden_spawn_tracker`. The game holds it
    /// in `sculk.tracker` for the player's turn, as it holds `saved`.
    pub warden: crate::sculk::WardenSpawnTracker,
    /// Server-owned attachment data for this player.
    pub attachments: horizon_mod_runtime::attachments::ResidentAttachments,
    /// `ServerPlayer.seenCredits`: the end poem has been shown.
    pub seen_credits: bool,
    /// `ServerPlayer.wonGame`: the End poem is showing. Vanilla has taken the player out of the level;
    /// the player waits for its client's PERFORM_RESPAWN.
    pub won_game: bool,
    /// `ServerPlayer.postEffects` and `postEffectsDirty`.
    pub post_effects: Vec<String>,
    pub post_effects_dirty: bool,
    /// `ServerPlayer.recipeBook`.
    pub recipe_book: crate::recipe_book::Settings,
    /// `PlayerAdvancements.lastSelectedTab`: the advancement tab the player
    /// last opened, as its id, when the server kept it (a root with a display).
    pub selected_tab: Option<String>,
    /// `PlayerAdvancements`: the criteria obtained, whether they came from
    /// the player's file, the advancements the client was last told it may
    /// see (empty before the first packet), and those whose progress
    /// changed since (`progressChanged`).
    pub advancements: crate::advancements::Progress,
    pub advancement_save: crate::save::AdvancementSave,
    pub advancements_loaded: bool,
    pub advancements_read_failed: bool,
    pub advancements_visible: Vec<bool>,
    pub advancements_changed: std::collections::BTreeSet<usize>,
    /// Completions whose progress must reach this client without a toast.
    pub quiet_advancements: std::collections::BTreeSet<usize>,
    /// The server's scoreboard as this player's client has it (lan/scoreboard.rs).
    pub scoreboard: super::scoreboard::View,
    /// Whether this guest has received its initial `updateEntireScoreboard` sync.
    pub scoreboard_synced: bool,
    /// Recipes unlocked since the client was last told
    /// (`ServerRecipeBook.addRecipes` sends them).
    pub recipes_unlocked: Vec<String>,
}

/// What a client tick left as its player's known movement ([`Guest::end_movement_tick`]).
#[derive(Clone, Copy, Debug)]
pub struct TickMovement {
    known: [f64; 3],
    /// The movement revision at its end.
    movements: u32,
}

impl Guest {
    /// Mark the change of owner on the same log timeline as movement corrections and deaths.
    pub fn trace_handoff(&self, reason: &str) {
        if trace_movement() {
            log::info!("[handoff] {}: {reason} in {}", self.name, self.dimension);
        }
    }

    /// Allocate the next protocol window and a non-reusable menu identity.
    pub fn next_menu_window(&mut self) -> i32 {
        self.next_window = self.next_window % 100 + 1;
        self.menu_generation = menu_generation();
        self.next_window
    }

    /// Sends the play disconnect with `reason` and keeps `text` (the reason as the log's
    /// "lost connection" line gives it, as vanilla's), once: while the disconnect is pending a
    /// second one is refused and the first reason stands. Whether this call started it.
    pub fn begin_disconnect(&mut self, text: String, reason: horizon_core::nbt::Tag) -> bool {
        if self.disconnect_pending {
            return false;
        }
        self.disconnect_pending = true;
        self.displacements.clear();
        self.left_reason = text;
        self.sender.disconnect(reason);
        true
    }

    /// Keep the pending logout registered while this guest is temporarily back in the hub.
    pub fn take_logout_guard(&mut self) -> Option<Arc<super::Logout>> {
        self.logout_guard.take()
    }

    pub fn participates_online(&self) -> bool {
        self.kind == GuestKind::Network
    }
    pub fn participates_in_player_simulation(&self) -> bool {
        self.kind == GuestKind::Network
    }
    /// A connectionless player a mod made (`Host::fake_player`): what `PlayerRef::is_fake`
    /// answers, and what may `perform_action`.
    pub fn is_fake(&self) -> bool {
        self.kind == GuestKind::Fake
    }
    /// Indexed separately so ordinary machines add no work to simulation queries.
    pub(super) fn has_fake_presence(&self) -> bool {
        self.is_fake() && self.fake_presence != mod_api::FakePlayerPresence::default()
    }
    pub(super) fn fake_present_in(&self, dimension: &str) -> bool {
        self.is_fake()
            && self.placed
            && !self.dead
            && !self.disconnect_pending
            && self.dimension == dimension
    }
    /// Whether this guest is a dedicated-server virtual operator actor (`[virtual_operator]`).
    pub fn is_virtual_operator(&self) -> bool {
        self.kind == GuestKind::VirtualOperator
    }
    /// Whether packets sent directly to this guest (`Guest::send`) should be delivered:
    /// network players over their connection, and virtual operators into their capture sink.
    pub fn receives_packets(&self) -> bool {
        matches!(self.kind, GuestKind::Network | GuestKind::VirtualOperator)
    }
    /// Whether the guest is online and placed in level `dimension`: one of the
    /// level's players (`ServerLevel.players`).
    pub fn placed_in(&self, dimension: &str) -> bool {
        self.participates_online() && self.placed && self.dimension == dimension
    }
    /// Whether the guest is sent level `dimension`: placed in it, or held, which
    /// looks at it without being part of it.
    pub fn watches_level(&self, dimension: &str) -> bool {
        self.participates_online() && (self.placed || self.held) && self.dimension == dimension
    }
    /// Whether the guest's client views level `dimension` besides its own (arismoko/horizon#3716): its areas
    /// name it, or its client holds chunks of it still. It is not one of that level's players.
    pub fn views_level(&self, dimension: &str) -> bool {
        self.participates_online()
            && self.placed
            && self.dimension != dimension
            && self.viewed.in_level(dimension)
    }
    /// `ChunkMap.isChunkTracked`: whether the guest watches chunk `(x, z)` of
    /// level `dimension`, inside its view (`ChunkTrackingView.contains`) and
    /// sent rather than pending. A far-ring column past the view is not tracked.
    pub fn tracks_chunk(&self, dimension: &str, (x, z): (i32, i32)) -> bool {
        self.watches_level(dimension)
            && self.sent_chunks.contains(&(x, z))
            && self
                .center
                .is_some_and(|(cx, cz)| super::hub::tracked(cx, cz, self.view_distance, x, z))
    }

    /// Whether this guest is currently tracking entity `id` in `dimension` (in its own level or
    /// through a viewed level).
    pub fn tracks_entity(&self, dimension: &str, id: i32) -> bool {
        (self.dimension == dimension && self.tracker.is_tracking(id))
            || self
                .viewed
                .views
                .get(dimension)
                .is_some_and(|view| view.tracker.is_tracking(id))
    }
}

/// Dispatch `block_interaction_range`: `within` arrives with the game's answer
/// and any listener may change it.
#[inline(always)]
pub fn native_block_interaction_range(
    context: &LoopContext,
    player: u128,
    pos: BlockPos,
    buffer: f64,
    within: &mut bool,
) {
    crate::native_client_hooks::block_interaction_range(context, player, pos, buffer, within);
}

#[path = "reach.rs"]
mod reach;
pub use reach::{
    eye_to_aabb_distance_squared, eye_to_box_closest_and_distance_squared,
    eye_to_box_distance_squared, within_block_range,
};

#[cfg(test)]
#[path = "guest_component_tests.rs"]
mod component_tests;

mod body;
mod init;
mod send;
mod stack_encode;
mod stack_writers;
#[cfg(test)]
use stack_encode::{first_report, has_encoder};
pub(super) use stack_encode::{network_stack, resolve_profile};
pub use stack_encode::{stack_to_network, stack_with_blocks};
#[cfg(test)]
use stack_writers::builtin_component;
pub use stack_writers::firework_components;

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_protocol::buf::{Codec, Reader, Writer};
    use horizon_protocol::item::{Component, component};

    fn guest_at(position: [f64; 3]) -> Guest {
        let (tx, _rx) = std::sync::mpsc::channel();
        Guest::new(
            Joined {
                conn: 0,
                uuid: 0,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(std::sync::atomic::AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            position,
            10,
        )
    }

    /// The prepared game data a body needs, or `None` without it.
    fn resources() -> Option<(crate::assets::Assets, crate::motion::MotionResources)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("movement-properties.nbt").exists() {
            eprintln!("skipped: prepared resources unavailable");
            return None;
        }
        let assets = crate::assets::Assets::load(&root).ok()?;
        let resources = crate::motion::MotionResources::load(&root, &assets).ok()?;
        Some((assets, resources))
    }

    /// `/attribute @s <attribute> base set`, as `AttributeCommand` runs it,
    /// and the next tick's `refreshDirtyAttributes` (the box of a new scale).
    fn set_base(m: &mut PlayerMotion, attribute: &str, value: f64) {
        let key = m.attributes.key(attribute).unwrap();
        let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
        m.attributes
            .edit(&handle, |attribute, observer| {
                attribute.set_base_value(value, observer)
            })
            .unwrap();
        m.refresh_attributes().unwrap();
    }

    /// The `reach` cases of tools/test_special_attack_parity.py: the guest
    /// check against vanilla `Player.isWithinBlockInteractionRange`, one
    /// `reach <bool>` row per case. Only the harness's run of this binary
    /// (its env var set) reaches this; without it, it does nothing.
    #[test]
    #[ignore = "needs prepared resources and HORIZON_REACH_CASES=INPUT,OUTPUT"]
    fn reach_cases_without_world_startup() {
        let Some(spec) = std::env::var_os("HORIZON_REACH_CASES") else {
            return;
        };
        let spec = spec.to_string_lossy();
        let (input, output) = spec
            .split_once(',')
            .expect("HORIZON_REACH_CASES=INPUT,OUTPUT");
        let text = std::fs::read_to_string(input).expect("reach cases input");
        let Some((_assets, resources)) = resources() else {
            panic!("prepared resources required for reach cases");
        };
        let mut rows = Vec::new();
        for line in text.lines() {
            let case: serde_json::Value = serde_json::from_str(line).expect("reach case json");
            let Some(op) = case.get("reach") else {
                continue;
            };
            let pos = &op["player"];
            let at = [
                pos[0].as_f64().unwrap(),
                pos[1].as_f64().unwrap(),
                pos[2].as_f64().unwrap(),
            ];
            let mut g = guest_at(at);
            let creative = op["creative"].as_bool().unwrap_or(false);
            if creative {
                g.game_mode = CREATIVE;
            }
            if op["body"].as_bool().unwrap_or(true) {
                let mut m = PlayerMotion::new(&resources, Vec3::new(at[0], at[1], at[2])).unwrap();
                if let Some(base) = op["base"].as_f64() {
                    set_base(&mut m, "minecraft:block_interaction_range", base);
                }
                if creative {
                    m.set_modifier(
                        "minecraft:block_interaction_range",
                        "minecraft:creative_mode_block_range",
                        0.5,
                        "add_value",
                        true,
                    )
                    .unwrap();
                }
                g.motion = Some(Box::new(m));
            }
            let target = &op["pos"];
            let t = [
                target[0].as_i64().unwrap() as i32,
                target[1].as_i64().unwrap() as i32,
                target[2].as_i64().unwrap() as i32,
            ];
            rows.push(format!(
                "reach {}",
                g.within_block_range(t, op["buffer"].as_f64().unwrap_or(0.0))
            ));
        }
        std::fs::write(output, rows.join("\n") + "\n").unwrap();
    }

    include!("guest/tests.rs");
}
