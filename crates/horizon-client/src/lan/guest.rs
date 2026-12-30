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
use horizon_protocol::{
    attachment_sync, exhaustion_sync, head_rotation_sync,
    item::Stack,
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

impl SavedBody {
    /// The body state of `motion`, to save.
    pub fn of(motion: &PlayerMotion) -> Self {
        let v = motion.velocity;
        Self {
            fire_ticks: motion.fire_ticks,
            air: motion.air,
            fall_distance: motion.fall_distance,
            velocity: [v.x, v.y, v.z],
            food_exhaustion: motion.health.food.exhaustion,
            food_tick_timer: motion.health.food.timer,
            ticks_frozen: motion.ticks_frozen,
            tick_count: motion.health.tick_count,
            no_gravity: motion.no_gravity,
            invulnerable: motion.health.permanently_invulnerable,
            invulnerable_time: motion.health.invulnerable_time,
            impulse: motion.impulse,
            spawn_extra_particles_on_fall: motion.spawn_extra_particles_on_fall,
        }
    }
    /// Put it on a new body.
    pub fn apply(self, motion: &mut PlayerMotion) {
        motion.fire_ticks = self.fire_ticks;
        motion.air = self.air;
        motion.fall_distance = self.fall_distance;
        let [x, y, z] = self.velocity;
        motion.velocity = Vec3::new(x, y, z);
        motion.health.food.exhaustion = self.food_exhaustion;
        motion.health.food.timer = self.food_tick_timer;
        motion.ticks_frozen = self.ticks_frozen;
        motion.health.tick_count = self.tick_count;
        motion.no_gravity = self.no_gravity;
        motion.health.permanently_invulnerable = self.invulnerable;
        motion.health.invulnerable_time = self.invulnerable_time;
        motion.impulse = self.impulse;
        motion.spawn_extra_particles_on_fall = self.spawn_extra_particles_on_fall;
    }
}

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

struct GuestInit {
    conn: u32,
    uuid: u128,
    name: String,
    properties: Vec<horizon_protocol::packets::login::Property>,
    info: ClientInformation,
    brand: String,
    sender: PlayerSender,
    latency: Arc<AtomicI32>,
    address: std::net::SocketAddr,
    expected: bool,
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
    /// An acknowledgement retained while the player was frozen in a handover: the engine
    /// handles it without asking the `serverbound_packet` listeners, which never hear it.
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

impl Displacements {
    fn next_sequence(&self) -> Option<u64> {
        const MAX_IN_FLIGHT: usize = 64;
        if self.pending.len() >= MAX_IN_FLIGHT {
            return None;
        }
        self.sequence.checked_add(1)
    }

    fn record(&mut self, sequence: u64, sent: u64, delta: [f64; 3]) {
        debug_assert_eq!(sequence, self.sequence + 1);
        self.sequence = sequence;
        self.pending.push_back(Displacement {
            sequence,
            sent,
            delta,
        });
    }

    pub(super) fn expired(&self, tick: u64) -> bool {
        self.pending
            .front()
            .is_some_and(|d| tick.saturating_sub(d.sent) > 20)
    }

    pub(super) fn in_flight(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn rebase(&self, mut position: [f64; 3]) -> [f64; 3] {
        for movement in &self.pending {
            for (axis, delta) in position.iter_mut().zip(movement.delta) {
                *axis += delta;
            }
        }
        position
    }

    pub(super) fn acknowledge(&mut self, data: &[u8]) {
        if self.pending.front().is_some_and(|d| {
            player_displacement::decode_ack(data).is_ok_and(|ack| ack == d.sequence)
        }) {
            self.pending.pop_front();
        }
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }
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
    pub(super) logout_guard: Option<Arc<()>>,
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

    pub fn new(j: Joined, entity_id: i32, position: [f64; 3], view_distance: i32) -> Self {
        let Joined {
            conn,
            uuid,
            name,
            properties,
            info,
            brand,
            sender,
            latency,
            address,
            expected,
        } = j;
        Self::with_defaults(
            GuestKind::Network,
            GuestInit {
                conn,
                uuid,
                name,
                properties,
                info,
                brand,
                sender,
                latency,
                address,
                expected,
            },
            entity_id,
            position,
            view_distance,
        )
    }

    pub fn connectionless(
        conn: u32,
        uuid: u128,
        name: String,
        entity_id: i32,
        position: [f64; 3],
        motion: PlayerMotion,
    ) -> Self {
        let init = GuestInit {
            conn,
            uuid,
            name,
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: String::new(),
            sender: PlayerSender::disabled(),
            latency: Arc::default(),
            address: ([0, 0, 0, 0], 0).into(),
            expected: false,
        };
        let mut guest = Self::with_defaults(GuestKind::Fake, init, entity_id, position, 2);
        guest.placed = true;
        // No connection ever reports the world loaded: the record is
        // material, and the body's damage policy treats it as loaded from
        // the start instead of invulnerable forever.
        guest.loaded = true;
        guest.loading = false;
        guest.load_timeout = 0;
        guest.motion = Some(Box::new(motion));
        guest
    }

    /// Creates an opt-in server-side virtual operator actor with permission level 4,
    /// creative abilities, no TCP socket, and a bounded in-memory packet capture sink.
    pub fn virtual_operator(
        conn: u32,
        uuid: u128,
        name: String,
        entity_id: i32,
        (dimension, position): (String, [f64; 3]),
        motion: Option<PlayerMotion>,
        sink: Arc<super::virtual_op::CaptureSink>,
    ) -> Self {
        let init = GuestInit {
            conn,
            uuid,
            name,
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "horizon-vop".into(),
            sender: PlayerSender::virtual_capture(sink),
            latency: Arc::default(),
            address: ([127, 0, 0, 1], 0).into(),
            expected: false,
        };
        let mut guest =
            Self::with_defaults(GuestKind::VirtualOperator, init, entity_id, position, 2);
        guest.placed = true;
        guest.loaded = true;
        guest.loading = false;
        guest.load_timeout = 0;
        guest.permission = 4;
        guest.game_mode = CREATIVE;
        guest.abilities.update_for_mode(CREATIVE);
        guest.dimension = dimension.into();
        guest.motion = motion.map(Box::new);
        guest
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
    pub fn take_logout_guard(&mut self) -> Option<Arc<()>> {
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

    fn with_defaults(
        kind: GuestKind,
        j: GuestInit,
        entity_id: i32,
        position: [f64; 3],
        view_distance: i32,
    ) -> Self {
        Self {
            residency: Default::default(),
            kind,
            fake_presence: Default::default(),
            conn: j.conn,
            address: j.address,
            last_action_tick: 0,
            chat_index: 0,
            chain: Default::default(),
            last_seen: Default::default(),
            signatures: Default::default(),
            chat: None,
            placed_at: 0,
            level_entered: 0,
            last_reported: (position, [0.0, 0.0]),
            move_packet_queue: VecDeque::new(),
            move_packets_told: (0, 0),
            center_sent: None,
            left_reason: String::new(),
            logout_guard: None,
            pending_move: None,
            displacements: Displacements::default(),
            disconnect_pending: false,
            leaving: false,
            personal_sidebar: false,
            personal_sidebar_number: 0,
            sent_sidebar_exists: false,
            sent_sidebar_number: 0,
            sent_sidebar_claims_slot: false,
            display_objectives: crate::fast_hash::FxHashMap::default(),
            uuid: j.uuid,
            name: j.name,
            properties: j.properties,
            profile_overrides: Vec::new(),
            profile_name: None,
            camera_target: None,
            entity_id,
            sender: j.sender,
            latency: j.latency,
            jitter_ms: 0,
            last_latency_ms: 0,
            view_distance: i32::from(j.info.view_distance).max(2).min(view_distance),
            distances_told: None,
            info: j.info,
            brand: j.brand,
            recipe_sync: Default::default(),
            position,
            held_ticket_chunk: None,
            view_center: None,
            previous_position: position,
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            on_ground: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            game_mode: SURVIVAL,
            previous_game_mode: None,
            permission: 0,
            debug_subscriptions: Vec::new(),
            sneaking: false,
            input: 0,
            vehicle: None,
            vehicle_order: 0,
            vehicle_good: None,
            vehicle_first_good: None,
            sprinting: false,
            fall_flying: false,
            sleeping: false,
            living_flags: 0,
            stuck: (0, 0),
            shoulders: [None; 2],
            bed: None,
            woke_from: None,
            sleep_timer: 0,
            sent_bed: None,
            spawn: None,
            respawn_elsewhere: None,
            awaiting_teleport: None,
            teleport_barrier_ping: None,
            use_on_waits: VecDeque::new(),
            use_on_waiting: None,
            awaiting_keeps_motion: false,
            landing: false,
            credits_pending: false,
            tp_held: false,
            teleport_counter: 0,
            watching: false,
            weather_override: None,
            time_override: None,
            teleport_tick: 0,
            first_good: position,
            received_moves: 0,
            known_moves: 0,
            client_is_floating: false,
            above_ground_ticks: 0,
            hover_excused: false,
            held_up_until: None,
            vehicle_floating: false,
            above_ground_vehicle_ticks: 0,
            vehicle_gravity: 0.0,
            vehicle_rests: false,
            rests_on_ground: false,
            support_blocks_sent: 0,
            claim_blocks: Default::default(),
            position_this_tick: false,
            movement_this_tick: false,
            anticheat: Default::default(),
            record: None,
            client_sprinting: false,
            replay: None,
            riptide_charge: None,
            riptide_launch: None,
            heard_use: None,
            changes: Default::default(),
            pings: Default::default(),
            new_player: Default::default(),
            moved: false,
            tab: Default::default(),
            loaded: false,
            loading: true,
            load_timeout: CLIENT_LOADED_TIMEOUT,
            restart_grace: None,
            loading_exempt_until: 0,
            unsent_exempt_until: 0,
            center: None,
            sent_chunks: Default::default(),
            far_sent_chunks: Default::default(),
            referenced: Default::default(),
            watched: Default::default(),
            chunk_queue: Vec::new(),
            view_sent: false,
            far_queue: Vec::new(),
            far_cursor: 0,
            far_retry: None,
            far_retry_deferred: false,
            unacknowledged: 0,
            max_unacknowledged: 1,
            chunks_per_tick: 9.0,
            batch_quota: 0.0,
            stale_batches: 0,
            first_batch_sent: false,
            chunk_baseline_pings: None,
            chunk_baseline_tick: 0,
            collision_exclusions: Default::default(),
            tracker: Tracker::default(),
            motion: None,
            loaded_body: None,
            carried_attributes: None,
            carried_hit: None,
            carried_ticks: None,
            carried_no_gravity: false,
            saved_vehicle: None,
            saved_vehicle_waited: 0,
            logs_kept: None,
            inventory: vec![None; 36],
            armor: [None, None, None, None],
            location_equipment: Default::default(),
            force_location_effects: false,
            offhand: None,
            equipment: Default::default(),
            equipment_cache: Default::default(),
            selected: 0,
            carried: None,
            retained_cursor: false,
            retained_inputs: Vec::new(),
            provenance_print: 0,
            provenance_observation: None,
            craft_grid: Default::default(),
            craft_result: None,
            ender_items: vec![None; 27],
            native_menu: Vec::new(),
            native_menu_counts: Vec::new(),
            health: 20.0,
            saved_absorption: None,
            food: 20,
            saturation: 5.0,
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            score: 0,
            xp_seed: 0,
            effects: Default::default(),
            modified_effect_particles: None,
            sent_effects: Vec::new(),
            sent_boss_bars: std::collections::HashMap::new(),
            vehicle_effects: None,
            menu_sent: vec![None; 46],
            sent_carried: Some(None),
            menu_state: 0,
            sent_health: None,
            sent_exhaustion: None,
            sent_xp: None,
            sent_score: 0,
            sent_air: (300, 0.0),
            sent_frozen: 0,
            sent_no_gravity: false,
            sent_shared: 0,
            glide_end_unsent: false,
            glide_landing: 0,
            glide_support: false,
            sent_pose: Pose::Standing,
            sent_main_hand: 1,
            sent_skin: 0,
            sent_shoulders: [None; 2],
            sent_stuck: (0, 0),
            last_death: None,
            ack_up_to: std::cell::Cell::new(-1),
            corrected_blocks: Default::default(),
            waypoint_ranges: std::cell::Cell::new(None),
            waypoint_icon: Default::default(),
            sent_selected: 0,
            inbox: VecDeque::new(),
            joined_tick: 0,
            pullbacks: Default::default(),
            ticks: 0,
            moves: Vec::new(),
            moves_before_teleport: 0,
            moves_from_ground: false,
            bursts_after_moves: Vec::new(),
            movement: MovementHistory::default(),
            known_movement: [0.0; 3],
            dead: false,
            death_canceled: false,
            after_arrival: None,
            unhandled: Vec::new(),
            death_time: 0,
            placed: false,
            handover: None,
            expected: j.expected,
            held: false,
            viewed: Default::default(),
            held_since: 0,
            imported: false,
            arrival_announce: true,
            arrival_handover: None,
            arrival_recentered: false,
            quiet_leave: false,
            released: false,
            transfer_unresolved: Vec::new(),
            hidden_commands: Vec::new(),
            hidden_command_paths: Vec::new(),
            abilities: Default::default(),
            dimension: "minecraft:overworld".into(),
            menu: None,
            next_window: 0,
            menu_generation: menu_generation(),
            drag: None,
            saved: None,
            warden: Default::default(),
            attachments: Default::default(),
            seen_credits: false,
            won_game: false,
            post_effects: Vec::new(),
            post_effects_dirty: true,
            recipe_book: Default::default(),
            selected_tab: None,
            advancements: Default::default(),
            advancements_loaded: false,
            advancements_read_failed: false,
            advancements_visible: Vec::new(),
            advancements_changed: Default::default(),
            quiet_advancements: Default::default(),
            scoreboard: Default::default(),
            scoreboard_synced: false,
            recipes_unlocked: Vec::new(),
        }
    }
    /// `ServerPlayer.onUpdateAbilities`: the guest's abilities, speeds included.
    pub fn abilities_packet(&self) -> play::Clientbound {
        play::Clientbound::PlayerAbilities(self.abilities.packet())
    }
    /// [`Self::send`] of a packet whose body was encoded once for every receiver.
    pub fn send_shared(&self, packet: &play::Clientbound, body: &super::Body) {
        if !self.participates_online() {
            return;
        }
        if self.record.is_some() {
            self.note_change(packet);
        }
        self.sender.send_many([body.clone()]);
    }
    /// Waypoint packets for this guest, in order, as [`Self::send`] and [`Self::send_shared`] each,
    /// under one lock of its connection: a crowd's locator bar sends this guest hundreds a tick.
    pub fn send_waypoints(&self, run: &[(u32, super::waypoints::Sent)]) {
        if !self.participates_online() {
            return;
        }
        if self.record.is_some() {
            run.iter().for_each(|(_, s)| self.note_change(s.packet()));
        }
        self.sender
            .send_many(run.iter().filter_map(|(_, s)| s.body()));
    }
    pub fn send(&self, packet: &play::Clientbound) {
        if !self.receives_packets() {
            return;
        }
        if self.record.is_some() {
            self.note_change(packet);
        }
        // Far terrain judges nothing of this player until the tick settles it in its new
        // level, so no tile of the old one is queued after the packet that leaves it.
        if matches!(
            packet,
            play::Clientbound::Respawn(_) | play::Clientbound::Login(_)
        ) {
            self.sender.level_changing();
            self.new_player
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let play::Clientbound::Ping(p) = packet {
            self.pings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sent(p.id, std::time::Instant::now());
        }
        match packet.try_encode() {
            Ok(body) => self.sender.send(body),
            Err(error) => eprintln!("[lan] send refused: {error}"),
        }
    }
    /// Whether the guest's play epoch has attachment sync negotiated (a vanilla client never
    /// offers it).
    pub fn negotiated_attachment_sync(&self) -> bool {
        crate::raw_payloads::negotiated(self.sender.payload_transport(), attachment_sync::CHANNEL)
    }
    /// Whether the guest's play epoch has head rotation sync negotiated (a vanilla client
    /// never offers it).
    pub fn negotiated_head_rotation_sync(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            head_rotation_sync::CHANNEL,
        )
    }
    /// Whether the guest's play epoch has exhaustion sync negotiated (a vanilla client
    /// never offers it, and a Horizon client offers it only when a loaded mod asked).
    pub fn negotiated_exhaustion_sync(&self) -> bool {
        crate::raw_payloads::negotiated(self.sender.payload_transport(), exhaustion_sync::CHANNEL)
    }
    /// Clear the last-sent exhaustion so the next vitals pass sends it again.
    pub fn reset_sent_exhaustion(&mut self) {
        self.sent_exhaustion = None;
    }
    /// The body's exhaustion, or the loaded body's until the first body exists.
    pub fn exhaustion(&self) -> f32 {
        self.motion
            .as_ref()
            .map(|m| m.health.food.exhaustion)
            .or_else(|| self.loaded_body.as_ref().map(|b| b.food_exhaustion))
            .unwrap_or(0.0)
    }
    /// Whether the guest's play epoch has `horizon:mod_particle_data` negotiated: it reads a
    /// mod particle's four numbers (`ParticleData::ModData`). An older Horizon build never
    /// offers it and is sent the name-only entry instead.
    pub fn negotiated_mod_particle_data(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            horizon_protocol::mod_particle_data::CHANNEL,
        )
    }
    /// Whether the guest's play epoch has both `horizon:general_entity` and
    /// `horizon:attachment_sync` negotiated: only such clients are paired with
    /// mod-declared general entities.
    pub fn negotiated_general_entity(&self) -> bool {
        crate::raw_payloads::negotiated(
            self.sender.payload_transport(),
            horizon_protocol::general_entity::CHANNEL,
        ) && self.negotiated_attachment_sync()
    }
    /// A connected, loaded player we can move without using a teleport.
    pub fn next_player_displacement(&self) -> Option<u64> {
        if !self.participates_online()
            || !self.placed
            || !self.client_loaded()
            || self.disconnect_pending
            || self.landing
            || self.handover.is_some()
            || self.awaiting_teleport.is_some()
            || self.vehicle.is_some()
            || self.watching
            || self.sleeping
            || !crate::raw_payloads::negotiated(
                self.sender.payload_transport(),
                player_displacement::CHANNEL,
            )
        {
            return None;
        }
        self.displacements.next_sequence()
    }

    /// Commit a displacement already sent to this client. The authoritative body and the
    /// packet validation baselines move together; walking still starts at the old report.
    pub fn record_player_displacement(
        &mut self,
        sequence: u64,
        tick: u64,
        from: [f64; 3],
        at: [f64; 3],
        grounded: bool,
    ) {
        let movement = std::array::from_fn(|i| at[i] - from[i]);
        self.displacements.record(sequence, tick, movement);
        self.previous_position = self.position;
        self.position = at;
        self.release_tickets();
        self.moved = true;
        self.on_ground = grounded;
        self.rests_on_ground = grounded;
        self.client_is_floating = false;
        for (i, delta) in movement.into_iter().enumerate() {
            self.first_good[i] += delta;
            self.last_reported.0[i] += delta;
            if let Some(pending) = self.pending_move.as_mut() {
                pending.report.to[i] += delta;
            }
        }
    }

    /// Passages to hold or forget (arismoko/horizon#3775), if the guest is on a Horizon client, the only
    /// one that reads them, and placed or held (a hand-over's arrival is sent its chunks,
    /// so their passages too); a message that cannot be written is not sent.
    pub fn send_passage_sync(&self, message: &passage_sync::Message) {
        if !(self.placed || self.held) || self.brand != "horizon" {
            return;
        }
        match passage_sync::encode(message) {
            Ok(data) => self.send(&play::Clientbound::CustomPayload(CustomPayload {
                channel: passage_sync::CHANNEL.into(),
                data,
            })),
            Err(e) => log::debug!("Horizon: passage sync not sent: {e}"),
        }
    }
    /// [`Self::send`] of a `ChunksBiomes` whose body is `packet.encode()`, the same
    /// bytes for each guest with those columns. `note_change` ignores that packet.
    pub fn send_chunks_biomes_body(&self, body: Vec<u8>) {
        if !self.participates_online() {
            return;
        }
        self.sender.send(body);
    }
    /// What `packet` changes about how the client moves, for the prediction's replay: kept until
    /// the tick's ping places it (`Hub::anticheat_ping`).
    fn note_change(&self, packet: &play::Clientbound) {
        use play::Clientbound as C;
        let own = |id: i32| id == self.entity_id;
        let change = match packet {
            C::SetEntityMotion(p) if own(p.id) => {
                Change::Velocity(horizon_protocol::buf::LpVec3::quantize(p.velocity))
            }
            // An explosion's push (26.4 sends it as its own packet, ahead of the
            // explode packet): the impulse added to the player's velocity.
            C::AddEntityMotion(p) if own(p.id) => Change::Knockback(p.impulse),
            C::UpdateAttributes(p) if own(p.id) => {
                let speed = self.motion.as_ref().and_then(|m| {
                    m.attributes
                        .key("minecraft:movement_speed")
                        .map(|k| k.attribute().registry_id())
                });
                let sprint = p
                    .values
                    .iter()
                    .find(|a| Some(a.attribute) == speed)
                    .map(|a| a.modifiers.iter().any(|m| m.id == "minecraft:sprinting"));
                Change::Attributes { sprint }
            }
            // Entity.DATA_SHARED_FLAGS_ID: its sprinting bit (0x08).
            C::SetEntityData(p) if own(p.id) => match p.values.iter().find(|v| v.0 == 0) {
                Some(&(_, _, horizon_protocol::entity_data::Value::Byte(flags))) => {
                    // Its gliding bit (0x80) is a change of its own.
                    self.changes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push((Change::Gliding(flags < 0), None));
                    Change::Sprinting(flags & 0x08 != 0)
                }
                _ => return,
            },
            C::UpdateMobEffect(p) if own(p.id) => Change::Effects,
            C::RemoveMobEffect(p) if own(p.id) => Change::Effects,
            C::PlayerAbilities(_) => Change::Abilities,
            // The chest slot (InventoryMenu's slot 6): a glider.
            C::ContainerSetSlot(p) if p.container == 0 && p.slot == 6 => Change::Abilities,
            C::ContainerSetContent(p) if p.container == 0 => Change::Abilities,
            // What the server sends after a teleport, the client takes where it put it.
            C::PlayerPosition(_) => Change::Teleport,
            _ => return,
        };
        // As the packet has them: the body's attributes were just sent from, and the effects are
        // the ones the packet is one of (the body's flags follow on the player's next turn).
        let worn = match change {
            Change::Attributes { .. } => self
                .motion
                .as_ref()
                .map(|m| Worn::Attributes(Box::new(m.attributes.clone()))),
            Change::Effects => Some(Worn::Effects(crate::effects::StatusFlags {
                protection: self
                    .motion
                    .as_ref()
                    .map_or_else(Vec::new, |m| m.status.protection.clone()),
                ..self.effects.status()
            })),
            _ => None,
        };
        self.changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((change, worn));
    }
    /// `Entity.stopRiding`: out of the vehicle it rode.
    pub fn stop_riding(&mut self) {
        (self.vehicle, self.vehicle_good, self.vehicle_first_good) = (None, None, None);
    }
    /// The body remains paired while alive, or until its twentieth death tick.
    pub fn body_present(&self) -> bool {
        self.health > 0.0 || self.death_time < 20
    }
    /// Whether this player's body blocks placing blocks (`EntityGetter.isUnobstructed`):
    /// placed, loaded, participating in simulation, not a spectator, and not yet removed
    /// (a dead player stays in the level until `LivingEntity.tickDeath` removes it at tick 20).
    pub fn blocks_building(&self) -> bool {
        self.participates_in_player_simulation()
            && self.placed
            && self.loaded
            && self.body_present()
            && !self.spectator()
    }
    /// `LivingEntity.tickDeath` for a dead player: true once its body is
    /// removed, 20 ticks after it died (`remove(KILLED)`, whose
    /// `Entity.setRemoved` stops its riding). The body sits in its vehicle
    /// until then.
    pub fn tick_death(&mut self) -> bool {
        self.death_time += 1;
        let removed = self.death_time >= 20;
        if removed {
            self.stop_riding();
        }
        removed
    }
    pub fn send_all(&self, packets: &[play::Clientbound]) {
        for p in packets {
            self.send(p);
        }
    }
    /// A new player at `at` (`ChunkMap.addEntity`; the tickets start there).
    pub fn place(&mut self, at: [f64; 3]) {
        self.movement.boundary = None;
        (
            self.position,
            self.previous_position,
            self.held_ticket_chunk,
        ) = (at, at, None);
    }
    /// `ServerChunkCache.move` after an accepted move: the tickets follow.
    pub fn accept_move(&mut self, to: [f64; 3]) {
        self.previous_position = self.position;
        (self.position, self.held_ticket_chunk) = (to, None);
    }
    /// `handlePlayerKnownMovement`: a move of its own or of its vehicle was taken, or
    /// (not `received`) taken back.
    pub fn set_known_movement(&mut self, moved: [f64; 3], received: bool) {
        self.known_movement = moved;
        self.movement_this_tick = received;
        self.movement.revision = self.movement.revision.wrapping_add(1);
    }
    /// A client tick ends (`handleClientTickEnd`): what it leaves as the known movement, none
    /// without a move in that tick.
    pub fn end_movement_tick(&mut self) -> TickMovement {
        let received = std::mem::take(&mut self.movement_this_tick);
        TickMovement {
            known: if received {
                self.known_movement
            } else {
                [0.0; 3]
            },
            movements: self.movement.revision,
        }
    }
    /// The known movement of a client tick that `end`ed, unless a move came since.
    pub fn leave_movement_tick(&mut self, end: TickMovement) {
        if end.movements == self.movement.revision {
            self.known_movement = end.known;
        }
    }
    /// The chunk the player's `DistanceManager` tickets are at. Teleporting
    /// does not move them: `ServerChunkCache.move` does, and its callers are an
    /// accepted move or the ack of a teleport (`handlePlayerPositionChange`),
    /// a vehicle or passenger move (`handleMoveVehicle`) and a camera
    /// (`ServerPlayer.setCamera` and its tick), whose chunk is `position`'s.
    pub fn ticket_chunk(&self) -> (i32, i32) {
        self.held_ticket_chunk
            .filter(|_| !self.watching)
            .unwrap_or_else(|| self.chunk())
    }
    /// A camera change or a passenger's move: the tickets follow `position`.
    pub fn release_tickets(&mut self) {
        self.held_ticket_chunk = None;
    }
    pub fn chunk(&self) -> (i32, i32) {
        (
            (self.position[0].floor() as i32) >> 4,
            (self.position[2].floor() as i32) >> 4,
        )
    }
    /// The chunk this player's chunk tracking is centred on (`ChunkMap.move`'s section): a mod's
    /// view centre, else their own chunk.
    pub fn view_chunk(&self) -> (i32, i32) {
        self.view_center.unwrap_or_else(|| self.chunk())
    }
    pub fn creative(&self) -> bool {
        self.game_mode == CREATIVE
    }
    /// ServerGamePacketListenerImpl.hasClientLoaded: not dead (waitingForRespawn) and
    /// loaded, or waited for long enough. Until then the player's actions are ignored.
    pub fn client_loaded(&self) -> bool {
        !self.dead && !self.credits_pending && self.load_timeout == 0
    }
    /// `ServerPlayerGameMode.changeGameModeForPlayer`: the mode left becomes
    /// the previous one; the mode already in use changes nothing.
    pub fn change_game_mode(&mut self, mode: i32) {
        if mode != self.game_mode {
            self.previous_game_mode = Some(self.game_mode);
            self.game_mode = mode;
            // Guest menu validity runs before the next player attribute tick.
            if let Some(body) = self.motion.as_mut() {
                body.update_creative_reach(mode == CREATIVE);
            }
        }
    }
    pub fn spectator(&self) -> bool {
        self.game_mode == SPECTATOR
    }
    /// Whether handlePlayerPositionChange's moved-wrongly check applies (the
    /// spectators and sleepers aside): not in creative, and not in the
    /// server body's `LivingEntity.isInPostImpulseGraceTime` (the 40 ticks
    /// after a wind charge's push, `ServerPlayer.onExplosionHit`, or a mace's
    /// smash).
    pub fn checks_wrong_moves(&self) -> bool {
        !self.creative()
            && !self
                .motion
                .as_ref()
                .is_some_and(|m| m.impulse.is_in_grace_time())
    }
    /// Its client's `minecraft:brand` is Horizon's: it reads the protocol's
    /// extensions, such as a native mod's particle (`Particle::horizon_only`).
    pub fn is_horizon(&self) -> bool {
        self.brand == "horizon"
    }
    /// `updateFallFlying` ends the glide (`glide_end_unsent`: its end reaches the client a tick later).
    pub fn end_glide(&mut self) {
        self.fall_flying = false;
        self.glide_end_unsent = true;
        self.glide_landing = if std::mem::take(&mut self.glide_support) {
            GLIDE_LANDING
        } else {
            0
        };
    }
    /// The pose this player's own data tells its client, where this sender owns it (standing,
    /// crouching, gliding): a glide's pose goes too (vanilla's updatePlayerPose), and one ended this
    /// tick still shows until the next tick's data, which this takes (`glide_end_unsent`). A mod-held
    /// pose (`EntityRef::set_pose` with `hold`) outranks that delay: the marker is consumed, but the
    /// held pose is what the owner and the watchers are both told.
    pub fn own_pose(&mut self) -> Option<Pose> {
        let glide_ended = std::mem::take(&mut self.glide_end_unsent);
        if let Some(m) = &self.motion
            && m.held_pose
        {
            return Some(m.pose);
        }
        let pose = if glide_ended {
            Pose::FallFlying
        } else {
            self.pose()
        };
        matches!(pose, Pose::Standing | Pose::Crouching | Pose::FallFlying).then_some(pose)
    }
    /// `Player.getDesiredPose`: a held pose first, then sleeping, gliding, then
    /// the body's own pose (swimming, crawling, crouching) once its server tick has run.
    pub fn pose(&self) -> Pose {
        if let Some(m) = &self.motion
            && m.held_pose
        {
            return m.pose;
        }
        if self.sleeping {
            Pose::Sleeping
        } else if self.fall_flying {
            Pose::FallFlying
        } else if let Some(m) = &self.motion {
            m.pose
        } else if self.sneaking && !self.abilities.flying {
            Pose::Crouching
        } else {
            Pose::Standing
        }
    }
    /// `Avatar.POSES` for the guest's pose, with its scale attribute: also for
    /// a pose the client has announced (gliding) before the body's own tick
    /// has taken it.
    pub fn dimensions(&self) -> Dimensions {
        let pose = self.pose();
        match &self.motion {
            Some(m) if m.pose == pose => m.dimensions,
            Some(m) => pose.dimensions(m.scale),
            None => pose.dimensions(1.0),
        }
    }
    /// `LivingEntity.tickHeadTurn` for a `ServerPlayer` (`ServerPlayer.doTick`).
    /// `ServerGamePacketListenerImpl.tickPlayer` sets `xo/yo/zo` to the player's
    /// current position right before `doTick`, and `ServerPlayer.canSimulateMovement`
    /// is false, so `xd`/`zd` are zero in `LivingEntity.tick()` and `yBodyRotT`
    /// stays `body_yaw`. The head-relative clamp still runs every tick: body yaw
    /// trails `yaw` within 50 degrees (`15` while blocking,
    /// `Player.getMaxHeadRotationRelativeToBody`).
    pub fn tick_head_turn(&mut self, blocking: bool) {
        let mut head_diff = (self.yaw - self.body_yaw) % 360.0;
        if head_diff >= 180.0 {
            head_diff -= 360.0;
        }
        if head_diff < -180.0 {
            head_diff += 360.0;
        }
        let max_head_rot = if blocking { 15.0 } else { 50.0 };
        if head_diff.abs() > max_head_rot {
            self.body_yaw += head_diff - head_diff.signum() * max_head_rot;
        }
    }

    /// The player's body is replaced (`ServerPlayer.restoreFrom`): the next
    /// one starts from the old one's attributes, all of them when it is the
    /// same player in another level (`restore_all`), only their base values
    /// after a death. The old body, for what else it hands over.
    pub fn new_body(&mut self, restore_all: bool) -> Option<Box<PlayerMotion>> {
        if !restore_all {
            self.body_yaw = 0.0;
            self.carried_hit = None;
            self.carried_ticks = None;
            self.carried_no_gravity = false;
            self.death_canceled = false;
            self.death_time = 0;
        }
        self.bursts_after_moves.clear();
        let mut m = self.motion.take()?;
        self.carried_attributes = Some(m.carried_attributes(restore_all));
        if restore_all {
            self.carried_hit = m.health.accepted_hit.take();
            self.carried_ticks = Some(m.health.tick_count);
            self.carried_no_gravity = m.no_gravity;
        }
        Some(m)
    }
    /// `ServerPlayer.restoreFrom(old, false)`'s `setHealth(getMaxHealth())`:
    /// the health a player comes back from a death with, the max health of
    /// the base values their next body takes over, before its equipment
    /// modifies it (40 after `/attribute @s minecraft:max_health base set
    /// 40`, not 20).
    pub fn respawn_health(&self, resources: &crate::motion::MotionResources) -> f32 {
        let Ok(mut body) = PlayerMotion::new(resources, Vec3::ZERO) else {
            return 20.0;
        };
        let _ = body.apply_saved_attributes(self.carried_attributes.as_ref());
        body.attribute("minecraft:max_health")
            .map_or(20.0, |max| max as f32)
    }
    /// The largest extent from the feet that the stored body's box (whatever its dimensions: scale, an
    /// `entity_size` listener) or any pose's box at its scale can reach, in blocks: 1.8 for a body of the standing
    /// size, and for a guest without a body.
    pub fn body_extent(&self) -> f64 {
        self.motion.as_ref().map_or(1.8, |m| {
            let d = m.dimensions;
            f64::from(d.height)
                .max(f64::from(d.width) / 2.0)
                .max(1.8 * f64::from(m.scale))
        })
    }
    /// `Entity.getBoundingBox`.
    pub fn bounds(&self) -> Aabb {
        let [x, y, z] = self.position;
        let d = self.dimensions();
        let half = f64::from(d.width) / 2.0;
        Aabb::new(
            Vec3::new(x - half, y, z - half),
            Vec3::new(x + half, y + f64::from(d.height), z + half),
        )
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dimensions().eye_height)
    }
    /// `Player.isWithinBlockInteractionRange(pos, buffer)` for the guest:
    /// reads the live `block_interaction_range` (4.5, 5 in creative, more with `/attribute`).
    pub fn within_block_range(&self, pos: [i32; 3], buffer: f64) -> bool {
        within_block_range(self.eye(), self.block_interaction_range() + buffer, pos)
    }
    /// `Player.isWithinBlockInteractionRange(pos, buffer)`, including any mod
    /// listening to `block_interaction_range`.
    pub fn within_interaction_range(
        &self,
        context: &LoopContext,
        pos: [i32; 3],
        buffer: f64,
    ) -> bool {
        let mut within = self.within_block_range(pos, buffer);
        native_block_interaction_range(
            context,
            self.uuid,
            BlockPos::new(pos[0], pos[1], pos[2]),
            buffer,
            &mut within,
        );
        within
    }
    /// Where the guest's eyes are: its feet raised by its pose's eye height.
    pub fn eye(&self) -> [f64; 3] {
        [
            self.position[0],
            self.position[1] + self.eye_height(),
            self.position[2],
        ]
    }
    /// `Player.isWithinBlockInteractionRange(pos, 1.0)`, which the server
    /// checks a block action against (ServerPlayerGameMode.handleBlockBreakAction,
    /// ServerGamePacketListenerImpl.handleUseItemOn): from the eyes of the
    /// guest's body in its pose (crouching, swimming, gliding), with its
    /// `block_interaction_range` (4.5, 5 in creative, more with `/attribute`),
    /// then any mod listening to `block_interaction_range`.
    pub fn may_reach_block(&self, context: &LoopContext, pos: [i32; 3]) -> bool {
        let eye = self
            .motion
            .as_ref()
            .map_or_else(|| self.eye_height(), |m| f64::from(m.dimensions.eye_height));
        let mut within = within_block_range(
            [self.position[0], self.position[1] + eye, self.position[2]],
            self.block_interaction_range() + 1.0,
            pos,
        );
        native_block_interaction_range(
            context,
            self.uuid,
            BlockPos::new(pos[0], pos[1], pos[2]),
            1.0,
            &mut within,
        );
        within
    }
    /// The inventory menu's 46 slots (ServerPlayer.inventoryMenu): 0 crafting
    /// result, 1..=4 crafting grid, 5..=8 armor, 9..=35 main, 36..=44 hotbar,
    /// 45 off hand. The stack where it lies, for comparing against what the
    /// client was last sent without copying it.
    pub fn menu_slot_ref(&self, slot: usize) -> Option<&ItemStack> {
        match slot {
            0 => self.craft_result.as_ref(),
            1..=4 => self.craft_grid[slot - 1].as_ref(),
            5..=8 => self.armor[slot - 5].as_ref(),
            9..=35 => self.inventory.get(slot).and_then(|s| s.as_ref()),
            36..=44 => self.inventory.get(slot - 36).and_then(|s| s.as_ref()),
            45 => self.offhand.as_ref(),
            _ => None,
        }
    }
    /// [`Self::menu_slot_ref`], copied: the slot's stack as it is now.
    pub fn menu_slot(&self, slot: usize) -> Option<ItemStack> {
        self.menu_slot_ref(slot).cloned()
    }
    /// The open menu's packets told the client every inventory slot: the
    /// inventory menu's own sync has nothing to add. Sent again, it could land
    /// on clicks the client has predicted since.
    pub fn inventory_told(&mut self) {
        for slot in 9..45 {
            self.menu_sent[slot] = self.menu_slot(slot);
        }
    }
    /// The open menu's packets also told the client the armour (5..=8) and
    /// off-hand (45) slots, so the inventory menu's sync has nothing to add.
    pub fn equipment_told(&mut self) {
        for slot in [5, 6, 7, 8, 45] {
            self.menu_sent[slot] = self.menu_slot(slot);
        }
    }
    /// `ServerPlayer.drop(boolean)`: `setRemoteSlot` on the selected hotbar
    /// slot of the open menu (the inventory menu without one) records what the
    /// dropping client already predicted, so the next broadcast sends the slot
    /// again once it changes back (a pickup refilling the stack).
    pub fn told_selected(&mut self) {
        let slot = 36 + self.selected;
        self.menu_sent[slot] = self.menu_slot(slot);
        let told = self.inventory.get(self.selected).cloned().flatten();
        if let Some(m) = self.menu.as_mut() {
            let at = m.size + 27 + self.selected;
            if m.sent.len() <= at {
                m.sent.resize(at + 1, None);
            }
            m.sent[at] = told;
        }
    }
    pub fn set_menu_slot(&mut self, slot: usize, item: Option<ItemStack>) {
        match slot {
            0 => self.craft_result = item,
            1..=4 => self.craft_grid[slot - 1] = item,
            5..=8 => self.armor[slot - 5] = item,
            9..=35 => self.inventory[slot] = item,
            36..=44 => self.inventory[slot - 36] = item,
            45 => self.offhand = item,
            _ => {}
        }
    }
}

/// `FireworkExplosion.STREAM_CODEC`'s fields (`Shape` by its BY_ID order).
fn network_explosion(
    e: &crate::particles::FireworkExplosion,
) -> horizon_protocol::item::FireworkExplosion {
    horizon_protocol::item::FireworkExplosion {
        shape: e.shape as i32,
        colors: e.colors.iter().map(|c| *c as i32).collect(),
        fade: e.fade.iter().map(|c| *c as i32).collect(),
        trail: e.trail,
        twinkle: e.twinkle,
    }
}

/// A rocket's `minecraft:fireworks` and a star's `minecraft:firework_explosion`.
pub fn firework_components(
    d: &crate::item_data::StackData,
) -> Vec<(i32, horizon_protocol::item::Component)> {
    use horizon_protocol::item::{Component, component};
    let mut out = Vec::new();
    if let Some((flight, explosions)) = &d.fireworks {
        out.push((
            component::FIREWORKS,
            Component::Fireworks {
                flight: i32::from(*flight),
                explosions: explosions.iter().map(network_explosion).collect(),
            },
        ));
    }
    if let Some(e) = &d.firework_explosion {
        out.push((
            component::FIREWORK_EXPLOSION,
            Component::FireworkExplosion(network_explosion(e)),
        ));
    }
    out
}

/// `DyeColor.getId` of a dye's name.
fn dye_id(name: &str) -> Option<i32> {
    crate::block_entity_render::DYES
        .iter()
        .position(|d| d.0 == name)
        .map(|i| i as i32)
}

/// `SignText.STREAM_CODEC` of a saved `SignText.CODEC` value: the four
/// messages, the four filtered ones when it has them, the dye's id (black when
/// absent) and the glow.
fn sign_text_bytes(text: &horizon_core::nbt::Tag) -> Option<Vec<u8>> {
    use horizon_core::nbt::Tag;
    let lines = |key: &str| match text.get(key) {
        Some(Tag::List(lines)) if lines.len() == 4 => Some(lines),
        _ => None,
    };
    let mut w = horizon_protocol::buf::Writer::new();
    lines("messages")?.iter().for_each(|line| w.nbt(line));
    let filtered = lines("filtered_messages");
    w.bool(filtered.is_some());
    filtered.into_iter().flatten().for_each(|line| w.nbt(line));
    let color = match text.get("color") {
        Some(Tag::String(color)) => color.to_string_lossy(),
        _ => "black".into(),
    };
    w.varint(dye_id(&color)?);
    w.bool(matches!(text.get("has_glowing_text"), Some(Tag::Byte(b)) if *b != 0));
    Some(w.data)
}

/// The off hand slot is conventionally 40 in saves and 45 in the menu.
/// `synced_id` names an entry of a synced registry (enchantments, trim
/// materials and patterns) by its id on this connection.
pub fn stack_to_network(
    item_id: impl Fn(&str) -> i32,
    synced_id: impl Fn(&str, &str) -> Option<i32>,
    s: &Option<ItemStack>,
) -> Option<Stack> {
    Some(network_stack(&item_id, &synced_id, s.as_ref()?))
}

/// Encode with the sending world's block definitions, including nested stacks.
pub fn stack_with_blocks(
    item_id: impl Fn(&str) -> i32,
    synced_id: impl Fn(&str, &str) -> Option<i32>,
    s: &Option<ItemStack>,
    blocks: Option<&horizon_world::registry::BlockRegistry>,
) -> Option<Stack> {
    Some(encode_stack(&item_id, &synced_id, s.as_ref()?, blocks))
}
/// `AdventureModePredicate.STREAM_CODEC` and `ItemAttributeModifiers.STREAM_CODEC`:
/// encode supported typed saved forms.
/// A failed child discards this entire local buffer, including its prefix.
fn builtin_component(
    name: &str,
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use horizon_core::nbt::Tag;
    use horizon_protocol::buf::Writer;
    let mut w = Writer::new();
    match name {
        "minecraft:attribute_modifiers" => {
            return crate::item_sync::attribute_modifiers::encode(value, ids);
        }
        "minecraft:can_place_on" | "minecraft:can_break" => {
            let predicates = match value {
                Tag::List(list) if !list.is_empty() => list.as_slice(),
                Tag::Compound(_) => std::slice::from_ref(value),
                _ => return None,
            };
            w.varint(i32::try_from(predicates.len()).ok()?);
            for predicate in predicates {
                write_block_predicate(predicate, ids, &mut w)?;
            }
        }
        "minecraft:tool" => write_tool(value, ids, &mut w)?,
        "minecraft:consumable" => write_consumable(value, ids, &mut w)?,
        "minecraft:bees" => write_bees(value, ids, &mut w)?,
        "minecraft:block_state" => write_block_state(value, &mut w)?,
        "minecraft:equippable" => write_equippable(value, ids, &mut w)?,
        "minecraft:attack_range" => return attack_range(value),
        "minecraft:death_protection" => write_death_protection(value, ids, &mut w)?,
        _ => return None,
    }
    Some(horizon_protocol::item::Component::Raw(w.data))
}

/// `ItemUseAnimation`'s network id (`ItemUseAnimation.STREAM_CODEC`, by ordinal).
fn use_animation_id(name: &str) -> Option<i32> {
    const NAMES: [&str; 12] = [
        "none",
        "eat",
        "drink",
        "block",
        "bow",
        "trident",
        "crossbow",
        "spyglass",
        "toot_horn",
        "brush",
        "bundle",
        "spear",
    ];
    NAMES.iter().position(|n| *n == name).map(|i| i as i32)
}

/// A string tag's text.
fn tag_text(value: &horizon_core::nbt::Tag) -> Option<String> {
    match value {
        horizon_core::nbt::Tag::String(text) => text.to_string().ok(),
        _ => None,
    }
}

/// `name` as the id a client can read: a valid resource location no longer than
/// its string may be.
fn resource_id(name: &str) -> Option<String> {
    horizon_client_core::identifier::parse_identifier(name).filter(|id| id.len() <= 32767)
}

/// `SoundEvent.STREAM_CODEC` (a holder) from its saved form: a registered event's
/// name, or an event of its own (`sound_id`, optional `range`).
fn write_sound(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_world::datafix::dynamic::as_number;
    if let Some(name) = tag_text(value) {
        let name = resource_id(&name)?;
        match ids("minecraft:sound_event", &name) {
            Some(id) => w.varint(id.checked_add(1)?),
            None => {
                w.varint(0);
                w.string(&name);
                w.bool(false);
            }
        }
        return Some(());
    }
    w.varint(0);
    w.string(&resource_id(&tag_text(value.get("sound_id")?)?)?);
    match value.get("range") {
        Some(range) => {
            w.bool(true);
            w.f32(as_number(range)?.float_value());
        }
        None => w.bool(false),
    }
    Some(())
}

/// `ConsumeEffect.STREAM_CODEC` from its saved form: the type's id, then its fields.
fn write_consume_effect(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number, namespaced};
    match namespaced(&tag_text(value.get("type")?)?).as_str() {
        "minecraft:apply_effects" => {
            w.varint(0);
            let effects = match value.get("effects")? {
                Tag::List(list) => list.as_slice(),
                single @ Tag::Compound(_) => std::slice::from_ref(single),
                _ => return None,
            };
            w.varint(i32::try_from(effects.len()).ok()?);
            for effect in effects {
                w.varint(ids(
                    "minecraft:mob_effect",
                    &namespaced(&tag_text(effect.get("id")?)?),
                )?);
                write_effect_details(effect, w);
            }
            w.f32(
                value
                    .get("probability")
                    .map_or(Some(1.0), |p| Some(as_number(p)?.float_value()))?,
            );
        }
        "minecraft:remove_effects" => {
            w.varint(1);
            write_holder_set("minecraft:mob_effect", value.get("effects")?, ids, w)?;
        }
        "minecraft:clear_all_effects" => w.varint(2),
        "minecraft:teleport_randomly" => {
            w.varint(3);
            w.f32(
                value
                    .get("diameter")
                    .map_or(Some(16.0), |d| Some(as_number(d)?.float_value()))?,
            );
            w.bool(
                value
                    .get("directional_particles")
                    .map_or(Some(true), |d| as_bool_opt(Some(d)))?,
            );
        }
        "minecraft:play_sound" => {
            w.varint(4);
            write_sound(value.get("sound")?, ids, w)?;
        }
        _ => return None,
    }
    Some(())
}

/// `Consumable.STREAM_CODEC` from `Consumable.CODEC`'s saved form. A field the
/// stack leaves out is written at its codec default: 1.6 seconds, eat, no
/// sound, particles, no effects.
fn write_consumable(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::{Tag, Tag::Compound};
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number};
    let Compound(_) = value else { return None };
    w.f32(
        value
            .get("consume_seconds")
            .map_or(Some(1.6), |s| Some(as_number(s)?.float_value()))?,
    );
    w.varint(use_animation_id(
        &value
            .get("animation")
            .map_or(Some("eat".to_owned()), tag_text)?,
    )?);
    // 26.4's `Optional<Holder<SoundEvent>>` has no default: absent means silent
    // (old 26.3 saves are upgraded by the 26.4 datafix).
    match value.get("sound") {
        Some(sound) => {
            w.bool(true);
            write_sound(sound, ids, w)?;
        }
        None => w.bool(false),
    }
    w.bool(
        value
            .get("has_consume_particles")
            .map_or(Some(true), |p| as_bool_opt(Some(p)))?,
    );
    let effects = match value.get("on_consume_effects") {
        Some(Tag::List(list)) => list.as_slice(),
        Some(_) => return None,
        None => &[],
    };
    w.varint(i32::try_from(effects.len()).ok()?);
    for effect in effects {
        write_consume_effect(effect, ids, w)?;
    }
    Some(())
}

/// `Bees.STREAM_CODEC` from the saved list: each `Occupant` as its
/// `TypedEntityData` (the entity type's registry id, then its data without
/// the id), `ticksInHive` and `minTicksInHive`.
fn write_bees(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    // An empty list is the hive item's default, which a patch leaves out.
    let Tag::List(bees) = value else {
        return None;
    };
    if bees.is_empty() {
        return None;
    }
    w.varint(i32::try_from(bees.len()).ok()?);
    for bee in bees {
        let Some(Tag::Compound(data)) = bee.get("entity_data") else {
            return None;
        };
        let mut data = data.clone();
        let Some(Tag::String(kind)) = data.remove(&"id".into()) else {
            return None;
        };
        let kind = horizon_world::datafix::dynamic::namespaced(&kind.to_string().ok()?);
        w.varint(ids("minecraft:entity_type", &kind)?);
        w.nbt(&Tag::Compound(data));
        let int = |key: &str| match bee.get(key) {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        };
        w.varint(int("ticks_in_hive")?);
        w.varint(int("min_ticks_in_hive")?);
    }
    Some(())
}

/// `BlockItemStateProperties.STREAM_CODEC` from the saved map: the count of
/// properties, then each name and value as strings.
fn write_block_state(
    value: &horizon_core::nbt::Tag,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(properties) = value else {
        return None;
    };
    w.varint(i32::try_from(properties.len()).ok()?);
    for (name, value) in properties {
        let Tag::String(value) = value else {
            return None;
        };
        w.string(&name.to_string().ok()?);
        w.string(&value.to_string().ok()?);
    }
    Some(())
}

/// `Tool.STREAM_CODEC` from `Tool.CODEC`'s saved form: the rules (blocks, an
/// optional speed and an optional `correct_for_drops`), then the default
/// mining speed, the wear per block and `can_destroy_blocks_in_creative`,
/// each at its codec default when the stack leaves it out.
fn write_tool(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    use horizon_world::datafix::dynamic::{as_bool_opt, as_number};
    let Tag::List(rules) = value.get("rules")? else {
        return None;
    };
    w.varint(i32::try_from(rules.len()).ok()?);
    for rule in rules.as_slice() {
        write_holder_set("minecraft:block", rule.get("blocks")?, ids, w)?;
        match rule.get("speed") {
            Some(speed) => {
                w.bool(true);
                w.f32(as_number(speed)?.float_value());
            }
            None => w.bool(false),
        }
        match rule.get("correct_for_drops") {
            Some(correct) => {
                w.bool(true);
                w.bool(as_bool_opt(Some(correct))?);
            }
            None => w.bool(false),
        }
    }
    let number = |key: &str| value.get(key).map(as_number);
    w.f32(match number("default_mining_speed") {
        Some(speed) => speed?.float_value(),
        None => 1.0,
    });
    // ExtraCodecs.NON_NEGATIVE_INT.
    let wear = match number("damage_per_block") {
        Some(wear) => wear?.int_value(),
        None => 1,
    };
    w.varint((wear >= 0).then_some(wear)?);
    w.bool(match value.get("can_destroy_blocks_in_creative") {
        Some(can) => as_bool_opt(Some(can))?,
        None => true,
    });
    Some(())
}

/// A `Codec.BOOL` field, at its codec default when the stack leaves it out.
fn write_flag(
    value: Option<&horizon_core::nbt::Tag>,
    default: bool,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(match value {
        Some(_) => horizon_world::datafix::dynamic::as_bool_opt(value)?,
        None => default,
    });
    Some(())
}

/// `ByteBufCodecs.optional` of a sound event's holder.
fn write_optional_sound(
    value: Option<&horizon_core::nbt::Tag>,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(value.is_some());
    value.map_or(Some(()), |sound| write_sound(sound, ids, w))
}

/// `ByteBufCodecs.optional` of a holder set.
fn write_optional_holder_set(
    registry: &str,
    value: Option<&horizon_core::nbt::Tag>,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.bool(value.is_some());
    value.map_or(Some(()), |set| write_holder_set(registry, set, ids, w))
}

/// `Equippable.STREAM_CODEC` from `Equippable.CODEC`'s saved form: the slot, the
/// optional equip sound, asset, camera overlay and allowed entities, the five
/// flags, then the optional shearing sound.
fn write_equippable(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    w.varint(crate::item_sync::equipment_slot_id(&tag_text(
        value.get("slot")?,
    )?)?);
    write_optional_sound(value.get("equip_sound"), ids, w)?;
    for key in ["asset_id", "camera_overlay"] {
        let id = value.get(key);
        w.bool(id.is_some());
        if let Some(id) = id {
            w.string(&resource_id(&tag_text(id)?)?);
        }
    }
    write_optional_holder_set(
        "minecraft:entity_type",
        value.get("allowed_entities"),
        ids,
        w,
    )?;
    for (key, default) in [
        ("dispensable", true),
        ("swappable", true),
        ("damage_on_hurt", true),
        ("equip_on_interact", false),
        ("can_be_sheared", false),
    ] {
        write_flag(value.get(key), default, w)?;
    }
    write_optional_sound(value.get("shearing_sound"), ids, w)
}

/// `AttackRange.STREAM_CODEC`: its six floats, each at its codec default when
/// the stack leaves it out.
fn attack_range(value: &horizon_core::nbt::Tag) -> Option<horizon_protocol::item::Component> {
    use horizon_items::properties::resolvable::Float;
    let mut fields = [0.0; 6];
    for (field, number) in fields
        .iter_mut()
        .zip(horizon_items::properties::attack_range::decode(value)?)
    {
        let Float::Constant(number) = number else {
            return None;
        };
        *field = number;
    }
    Some(horizon_protocol::item::Component::AttackRange(fields))
}

/// `DeathProtection.STREAM_CODEC`: the effects a saved holder gets.
fn write_death_protection(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(_) = value else { return None };
    let effects = match value.get("death_effects") {
        Some(Tag::List(effects)) => effects.as_slice(),
        Some(_) => return None,
        None => &[],
    };
    w.varint(i32::try_from(effects.len()).ok()?);
    effects
        .iter()
        .try_for_each(|effect| write_consume_effect(effect, ids, w))
}

/// `ByteBufCodecs.holderSet`: tags or direct registry entries, without item-id remapping.
fn write_holder_set(
    registry: &str,
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    if let Tag::String(name) = value {
        let name = name.to_string().ok()?;
        if let Some(tag) = name.strip_prefix('#') {
            if tag.is_empty() {
                return None;
            }
            w.varint(0);
            w.string(&resource_id(tag)?);
            return Some(());
        }
    }
    let entries = match value {
        Tag::List(list) => list.as_slice(),
        Tag::String(_) => std::slice::from_ref(value),
        _ => return None,
    };
    w.varint(i32::try_from(entries.len()).ok()?.checked_add(1)?);
    for entry in entries {
        let Tag::String(name) = entry else {
            return None;
        };
        let name = name.to_string().ok()?;
        if name.starts_with('#') {
            return None;
        }
        let id = ids(
            registry,
            &horizon_world::datafix::dynamic::namespaced(&name),
        )?;
        if id < 0 {
            return None;
        }
        w.varint(id);
    }
    Some(())
}

/// `BlockPredicate.STREAM_CODEC`: every admitted field is a conjunction.
fn write_block_predicate(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    let Tag::Compound(map) = value else {
        return None;
    };
    if map.keys().any(|k| {
        !matches!(
            k.to_string().ok().as_deref(),
            Some("blocks" | "state" | "nbt" | "components" | "predicates")
        )
    }) {
        return None;
    }
    w.bool(value.get("blocks").is_some());
    if let Some(blocks) = value.get("blocks") {
        write_holder_set("minecraft:block", blocks, ids, w)?;
    }
    w.bool(value.get("state").is_some());
    if let Some(Tag::Compound(state)) = value.get("state") {
        // StatePropertiesPredicate's codec iterates a Java HashMap. Keep the
        // existing map implementation and a private UTF-16 String key adapter.
        #[derive(PartialEq, Eq)]
        struct Key<'a>(&'a horizon_core::nbt::JavaString);
        impl horizon_core::java_hash_map::JavaKey for Key<'_> {
            fn java_hash(&self) -> i32 {
                self.0
                    .0
                    .iter()
                    .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(*c as i32))
            }
            fn comparable_compare(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.0.cmp(other.0))
            }
            fn tie_break(&self, other: &Self) -> std::cmp::Ordering {
                self.0.cmp(other.0)
            }
        }
        let mut ordered = horizon_core::java_hash_map::JavaHashMap::default();
        for (key, matcher) in state {
            ordered.put(Key(key), matcher);
        }
        w.varint(i32::try_from(state.len()).ok()?);
        let mut cursor = ordered.cursor();
        while let Some((key, matcher)) = ordered.next_entry(&mut cursor).ok()? {
            w.string(&key.0.to_string().ok()?);
            match matcher {
                Tag::String(exact) => {
                    w.bool(true);
                    w.string(&exact.to_string().ok()?);
                }
                Tag::Compound(range) => {
                    if range
                        .keys()
                        .any(|k| !matches!(k.to_string().ok().as_deref(), Some("min" | "max")))
                    {
                        return None;
                    }
                    w.bool(false);
                    for bound in ["min", "max"] {
                        w.bool(matcher.get(bound).is_some());
                        if let Some(v) = matcher.get(bound) {
                            let Tag::String(v) = v else {
                                return None;
                            };
                            w.string(&v.to_string().ok()?);
                        }
                    }
                }
                _ => return None,
            }
        }
    } else if value.get("state").is_some() {
        return None;
    }
    w.bool(value.get("nbt").is_some());
    if let Some(nbt) = value.get("nbt") {
        let parsed;
        let nbt = if let Tag::String(text) = nbt {
            let text = text.to_string().ok()?;
            let (tag, end) = horizon_core::nbt::parse_snbt(&text).ok()?;
            if !text[end..].trim().is_empty() {
                return None;
            }
            parsed = tag;
            &parsed
        } else {
            nbt
        };
        if !matches!(nbt, Tag::Compound(_)) {
            return None;
        }
        w.bytes(&horizon_core::nbt::write_network(nbt, Default::default()).ok()?);
    }
    write_matchers(value, ids, w)
}

/// `DataComponentMatchers.STREAM_CODEC`: bounded exact-name and partial custom-data forms.
fn write_matchers(
    value: &horizon_core::nbt::Tag,
    ids: &dyn Fn(&str, &str) -> Option<i32>,
    w: &mut horizon_protocol::buf::Writer,
) -> Option<()> {
    use horizon_core::nbt::Tag;
    for (field, expected, registry) in [
        (
            "components",
            "minecraft:custom_name",
            "minecraft:data_component_type",
        ),
        (
            "predicates",
            "minecraft:custom_data",
            "minecraft:data_component_predicate_type",
        ),
    ] {
        let Some(matchers) = value.get(field) else {
            w.varint(0);
            continue;
        };
        let Tag::Compound(map) = matchers else {
            return None;
        };
        w.varint(i32::try_from(map.len()).ok()?);
        for (name, matcher) in map {
            let name = horizon_world::datafix::dynamic::namespaced(&name.to_string().ok()?);
            if name != expected {
                return None;
            }
            let id = ids(registry, &name)?;
            if id < 0 {
                return None;
            }
            if field == "components" {
                let Tag::String(_) = matcher else {
                    return None;
                };
                w.varint(id);
                w.bytes(&horizon_core::nbt::write_network(matcher, Default::default()).ok()?);
            } else {
                let parsed;
                let compound = if let Tag::String(text) = matcher {
                    let text = text.to_string().ok()?;
                    let (tag, end) = horizon_core::nbt::parse_snbt(&text).ok()?;
                    if !text[end..].trim().is_empty() {
                        return None;
                    }
                    parsed = tag;
                    &parsed
                } else {
                    matcher
                };
                if !matches!(compound, Tag::Compound(_)) {
                    return None;
                }
                // The official partial-matcher stream codec consumes a TAG String
                // here, unlike BlockPredicate's COMPOUND_TAG above.
                let text = crate::snbt::to_snbt(compound);
                w.bool(true);
                w.varint(id);
                w.bytes(
                    &horizon_core::nbt::write_network(
                        &Tag::String(text.as_str().into()),
                        Default::default(),
                    )
                    .ok()?,
                );
            }
        }
    }
    Some(())
}

/// Project actual model holders; a direct definition never needs a registry id.
fn trim_component(
    trim: &crate::item_data::Trim,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use crate::item_data::trim::Holder;
    use horizon_protocol::item::{Component, TrimHolder, TrimMaterial, TrimPattern};
    let id = |registry: &str, name: &str| {
        if name.contains(':') {
            synced_id(registry, name)
        } else {
            synced_id(registry, &format!("minecraft:{name}"))
        }
    };
    let material = match &trim.0 {
        Holder::Named(name) => TrimHolder::Id(id("minecraft:trim_material", name)?),
        Holder::Direct(value) => TrimHolder::Direct(TrimMaterial {
            palette_id: value.palette_id.to_string(),
            description: value.description.clone(),
        }),
    };
    let pattern = match &trim.1 {
        Holder::Named(name) => TrimHolder::Id(id("minecraft:trim_pattern", name)?),
        Holder::Direct(value) => TrimHolder::Direct(TrimPattern {
            asset_id: value.asset_id.to_string(),
            description: value.description.clone(),
            decal: value.decal,
        }),
    };
    Some(match (material, pattern) {
        (TrimHolder::Id(material), TrimHolder::Id(pattern)) => {
            Component::Trim { material, pattern }
        }
        (material, pattern) => Component::TrimDirect { material, pattern },
    })
}
/// `PotionContents.STREAM_CODEC`: the potion's `minecraft:potion` id, the custom
/// colour, and the custom effects and name as the bytes the component keeps.
fn potion_contents(
    d: &crate::item_data::StackData,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
) -> Option<horizon_protocol::item::Component> {
    use horizon_core::nbt::Tag;
    let extra = |key: &str| {
        d.potion_extra
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    };
    let potion = d.potion.as_deref().and_then(|potion| {
        synced_id(
            "minecraft:potion",
            &horizon_world::datafix::dynamic::namespaced(potion),
        )
    });
    let color = crate::save::number(extra("custom_color")).map(|c| c as i32);
    let effects: Vec<_> = match extra("custom_effects") {
        Some(Tag::List(list)) => list
            .iter()
            .filter_map(|e| {
                let name = crate::save::text(e.get("id"))?;
                let id = synced_id(
                    "minecraft:mob_effect",
                    &horizon_world::datafix::dynamic::namespaced(&name),
                )?;
                Some((id, e))
            })
            .collect(),
        _ => Vec::new(),
    };
    let name = crate::save::text(extra("custom_name"));
    if potion.is_none() && color.is_none() && effects.is_empty() && name.is_none() {
        return None;
    }
    let mut rest = horizon_protocol::buf::Writer::new();
    if !effects.is_empty() || name.is_some() {
        rest.varint(effects.len() as i32);
        for (id, effect) in effects {
            rest.varint(id);
            write_effect_details(effect, &mut rest);
        }
        rest.bool(name.is_some());
        if let Some(name) = &name {
            rest.string(name);
        }
    }
    Some(horizon_protocol::item::Component::Potion {
        potion,
        color,
        rest: rest.data,
    })
}
/// `MobEffectInstance.Details.STREAM_CODEC` of a saved effect, as
/// `MobEffectInstance.CODEC` defaults it: the icon follows the particles, and
/// the hidden effect nests the same fields.
fn write_effect_details(effect: &horizon_core::nbt::Tag, w: &mut horizon_protocol::buf::Writer) {
    let flag =
        |key: &str, default: bool| crate::save::number(effect.get(key)).map_or(default, |v| v != 0);
    let visible = flag("show_particles", true);
    // The saved amplifier is the codec's unsigned byte: a byte of -56 is
    // 200, as the local potion accessor reads it, not a signed -56.
    let amplifier = match effect.get("amplifier") {
        Some(horizon_core::nbt::Tag::Byte(amp)) => i32::from(*amp as u8),
        other => crate::save::number(other).unwrap_or(0).clamp(0, 255) as i32,
    };
    w.varint(amplifier);
    w.varint(crate::save::number(effect.get("duration")).unwrap_or(0) as i32);
    w.bool(flag("ambient", false));
    w.bool(visible);
    w.bool(flag("show_icon", visible));
    let hidden = effect.get("hidden_effect");
    w.bool(hidden.is_some());
    if let Some(hidden) = hidden {
        write_effect_details(hidden, w);
    }
}
/// The components `network_stack` writes through `builtin_component`.
const BUILTIN_COMPONENTS: [(&str, i32); 10] = {
    use horizon_protocol::item::component::*;
    [
        ("minecraft:can_place_on", CAN_PLACE_ON),
        ("minecraft:can_break", CAN_BREAK),
        // The client predicts mining with the stack's own tool and shows
        // the stack's own attribute modifiers (#14641).
        ("minecraft:tool", TOOL),
        ("minecraft:consumable", CONSUMABLE),
        ("minecraft:attribute_modifiers", ATTRIBUTE_MODIFIERS),
        // A hive item's bees: its tooltip, its bundle weight and whether
        // it stacks all read them.
        ("minecraft:bees", BEES),
        // A block item's state: a hive's honey level, a statue's pose.
        ("minecraft:block_state", BLOCK_STATE),
        // Equipment and combat: where the stack is worn and what it looks like
        // there, and how it hits, blocks and saves its holder (#27689).
        ("minecraft:equippable", EQUIPPABLE),
        ("minecraft:attack_range", ATTACK_RANGE),
        ("minecraft:death_protection", DEATH_PROTECTION),
    ]
};

/// The components `network_stack` writes one by one.
const WRITTEN_COMPONENTS: [&str; 41] = [
    "minecraft:custom_data",
    "minecraft:max_stack_size",
    "minecraft:max_damage",
    "minecraft:damage",
    "minecraft:unbreakable",
    "minecraft:custom_name",
    "minecraft:item_name",
    "minecraft:item_model",
    "minecraft:lore",
    "minecraft:rarity",
    "minecraft:enchantments",
    "minecraft:custom_model_data",
    "minecraft:tooltip_display",
    "minecraft:repair_cost",
    "minecraft:enchantment_glint_override",
    "minecraft:glider",
    "minecraft:tooltip_style",
    "minecraft:kinetic_weapon",
    "minecraft:stored_enchantments",
    "minecraft:dyed_color",
    "minecraft:map_id",
    "minecraft:map_post_processing",
    "minecraft:charged_projectiles",
    "minecraft:bundle_contents",
    "minecraft:potion_contents",
    "minecraft:suspicious_stew_effects",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
    "minecraft:trim",
    "minecraft:instrument",
    "minecraft:ominous_bottle_amplifier",
    "minecraft:lodestone_tracker",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:profile",
    "minecraft:banner_patterns",
    "minecraft:base_color",
    "minecraft:container",
    "minecraft:painting/variant",
    "minecraft:sign_text_front",
    "minecraft:sign_text_back",
];

/// Whether `network_stack` can send a stack's own value of a built-in component.
fn has_encoder(name: &str) -> bool {
    has_hand_encoder(name) || crate::item_sync::codec::shape(name).is_some()
}

/// Whether `network_stack` writes `name` itself rather than by its description.
fn has_hand_encoder(name: &str) -> bool {
    BUILTIN_COMPONENTS.iter().any(|(known, _)| *known == name) || WRITTEN_COMPONENTS.contains(&name)
}

/// The components `network_stack` has already said it cannot send.
static UNSENT_COMPONENTS: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Whether `name` is new to `reported`, which keeps it from then on.
fn first_report(
    reported: &std::sync::Mutex<std::collections::BTreeSet<String>>,
    name: &str,
) -> bool {
    let mut reported = reported.lock().unwrap_or_else(|e| e.into_inner());
    !reported.contains(name) && reported.insert(name.to_owned())
}

/// A built-in component's id.
fn component_kind(name: &str) -> Option<i32> {
    let at = horizon_protocol::item::component::NAMES
        .iter()
        .position(|known| *known == name)?;
    Some(at as i32)
}

/// Convert a borrowed item template with the same component codecs as inventory slots.
pub(super) fn network_stack(
    item_id: &dyn Fn(&str) -> i32,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
    s: &ItemStack,
) -> Stack {
    encode_stack(item_id, synced_id, s, None)
}

fn encode_stack(
    item_id: &dyn Fn(&str) -> i32,
    synced_id: &dyn Fn(&str, &str) -> Option<i32>,
    s: &ItemStack,
    blocks: Option<&horizon_world::registry::BlockRegistry>,
) -> Stack {
    let enchantment_id = |name: &str| synced_id("minecraft:enchantment", name);
    let mut stack = Stack::new(item_id(&s.item), s.count as i32);
    if s.damage > 0 {
        stack.added.push((
            horizon_protocol::item::component::DAMAGE,
            horizon_protocol::item::Component::Int(s.damage as i32),
        ));
    }
    let enchantments: Vec<(i32, i32)> = s
        .enchantments()
        .iter()
        .filter_map(|(e, level)| Some((enchantment_id(e)?, *level as i32)))
        .collect();
    if !enchantments.is_empty() {
        stack.added.push((
            horizon_protocol::item::component::ENCHANTMENTS,
            horizon_protocol::item::Component::Enchantments(enchantments),
        ));
    }
    let stored: Vec<(i32, i32)> = s
        .stored_enchantments()
        .iter()
        .filter_map(|(e, level)| Some((enchantment_id(e)?, *level as i32)))
        .collect();
    if !stored.is_empty() {
        stack.added.push((
            horizon_protocol::item::component::STORED_ENCHANTMENTS,
            horizon_protocol::item::Component::Enchantments(stored),
        ));
    }
    if let Some(d) = s.data() {
        let glint = "minecraft:enchantment_glint_override";
        if d.other("!minecraft:enchantment_glint_override").is_some() {
            stack
                .removed
                .push(horizon_protocol::item::component::ENCHANTMENT_GLINT_OVERRIDE);
        } else if let Some(value) = d.other(glint).and_then(crate::item_data::component_bool) {
            stack.added.push((
                horizon_protocol::item::component::ENCHANTMENT_GLINT_OVERRIDE,
                horizon_protocol::item::Component::Bool(value),
            ));
        }
        // TridentItem.use runs on both peers: each must see the stack's own durability limit.
        if let Some(horizon_core::nbt::Tag::Int(max)) = d.other("minecraft:max_damage") {
            stack.added.push((
                horizon_protocol::item::component::MAX_DAMAGE,
                horizon_protocol::item::Component::Int(*max),
            ));
        }
        // Unbreakable is a unit component; clients need its presence for the
        // durability bar, tooltip and item model, including in single player.
        if d.other("minecraft:unbreakable").is_some() {
            stack.added.push((
                horizon_protocol::item::component::UNBREAKABLE,
                horizon_protocol::item::Component::Unit,
            ));
        }
        // Glider too: the client starts a glide on its own (`LocalPlayer.aiStep`:
        // `tryToStartFallFlying` reads `canGlideUsing`), so a chestplate given
        // `glider` by a command or a mod glides only if its client sees it.
        if matches!(
            d.other("minecraft:glider"),
            Some(horizon_core::nbt::Tag::Compound(_))
        ) {
            stack.added.push((
                horizon_protocol::item::component::GLIDER,
                horizon_protocol::item::Component::Unit,
            ));
        }
        if let Some(component) = d
            .other("minecraft:kinetic_weapon")
            .and_then(|value| crate::item_sync::kinetic::encode(value, synced_id))
        {
            stack
                .added
                .push((horizon_protocol::item::component::KINETIC_WEAPON, component));
        }
        // These built-ins use their own stream codecs, not the custom NBT route.
        for (name, kind) in BUILTIN_COMPONENTS {
            // `StackData::other` answers "!name" from the list alone (it is none of the fields it answers by
            // name): read it there, without building the key text for each built-in and stack.
            if d.other
                .iter()
                .any(|(key, _)| key.strip_prefix('!') == Some(name))
            {
                stack.removed.push(kind);
            } else if let Some(value) = d.other(name)
                && let Some(component) = builtin_component(name, value, synced_id)
            {
                stack.added.push((kind, component));
            }
        }
        let template = |tag: &horizon_core::nbt::Tag| {
            let inner = horizon_items::item_data::template_from(tag)?;
            if &*inner.item == "minecraft:air" || item_id(&inner.item) <= 0 {
                return None;
            }
            let mut w = horizon_protocol::buf::Writer::new();
            <horizon_protocol::item::Template as horizon_protocol::buf::Codec<_>>::write(
                &encode_stack(item_id, synced_id, &inner, blocks),
                &mut w,
            );
            Some(w.data)
        };
        let codec = crate::item_sync::codec::Encode {
            blocks,
            id: synced_id,
            template: &template,
            sound: &|value, w| write_sound(value, synced_id, w),
            holder_set: &|registry, value, w| write_holder_set(registry, value, synced_id, w),
        };
        let described = |name: &str, value: &horizon_core::nbt::Tag| {
            let bytes = crate::item_sync::codec::shape(name)?.encode(value, &codec)?;
            Some((
                component_kind(name)?,
                horizon_protocol::item::Component::Raw(bytes),
            ))
        };
        // Kept in its own field rather than among `other`.
        if d.pot_decorations.is_some()
            && let Some(value) = horizon_items::item_data::components_tag(0, Some(d))
                .as_ref()
                .and_then(|c| c.get("minecraft:pot_decorations"))
            && let Some(added) = described("minecraft:pot_decorations", value)
        {
            stack.added.push(added);
        }
        for (name, value) in &d.other {
            let (removed, kind) = match name.strip_prefix('!') {
                Some(kind) => (true, kind),
                None => (false, name.as_str()),
            };
            if removed {
                // Resolve every removal through the peer's canonical registry, including
                // built-ins without a modelled value. Earlier codec branches may have
                // already recorded this removal.
                if let Some(id) = crate::item_sync::codec::shape(kind)
                    .and_then(|_| component_kind(kind))
                    .or_else(|| synced_id("minecraft:data_component_type", kind))
                    && !stack.removed.contains(&id)
                {
                    stack.removed.push(id);
                }
            } else if horizon_protocol::item::custom::id(kind).is_some() {
                if let Some(id) = synced_id("minecraft:data_component_type", kind) {
                    stack
                        .added
                        .push((id, horizon_protocol::item::Component::Nbt(value.clone())));
                } else {
                    log::warn!("Cannot send custom component {kind} to this peer");
                }
            } else if !has_hand_encoder(kind)
                && let Some(added) = described(kind, value)
            {
                stack.added.push(added);
            } else if !has_encoder(kind) && first_report(&UNSENT_COMPONENTS, kind) {
                log::warn!(
                    "Item component {kind} has no network encoder: clients see the item's default"
                );
            }
        }
        if let Some(rgb) = d.dyed_color {
            stack.added.push((
                horizon_protocol::item::component::DYED_COLOR,
                horizon_protocol::item::Component::Int(rgb),
            ));
        }
        if let Some(trim) = &d.trim
            && let Some(component) = trim_component(trim, synced_id)
        {
            stack
                .added
                .push((horizon_protocol::item::component::TRIM, component));
        }
        // BannerPatternLayers: each pattern a reference into the synced registry;
        // a layer that has none leaves the stack without the component. An
        // ominous banner made by the raid keeps only its flag, so its layers
        // are the ones the NBT encoder synthesises from it.
        let patterns: Option<Vec<(&str, &str)>> =
            if d.ominous_banner && d.banner_patterns.is_empty() {
                Some(crate::item_data::OMINOUS_LAYERS.to_vec())
            } else {
                // A direct holder is not in the synced registry: one in the list
                // leaves the stack without the component, as an unknown id does.
                d.banner_patterns
                    .iter()
                    .map(|layer| Some((layer.pattern.id()?, &*layer.color)))
                    .collect()
            };
        let layers: Option<Vec<(i32, i32)>> = patterns
            .unwrap_or_default()
            .iter()
            .map(|(pattern, color)| {
                let name = if pattern.contains(':') {
                    pattern.to_string()
                } else {
                    format!("minecraft:{pattern}")
                };
                Some((
                    synced_id("minecraft:banner_pattern", &name)?,
                    dye_id(color)?,
                ))
            })
            .collect();
        if let Some(layers) = layers.filter(|layers| !layers.is_empty()) {
            stack.added.push((
                horizon_protocol::item::component::BANNER_PATTERNS,
                horizon_protocol::item::Component::BannerPatterns(layers),
            ));
        }
        // The raid captain's banner: `Raid.getBannerComponentPatch` gives it
        // the ominous name, rarity and hidden layers, which `StackData` keeps
        // as `ominous_banner` rather than in `other` (#12530).
        if d.ominous_banner {
            stack.added.push((
                horizon_protocol::item::component::ITEM_NAME,
                horizon_protocol::item::Component::Text(horizon_core::nbt::Tag::compound([(
                    "translate",
                    horizon_core::nbt::Tag::String("block.minecraft.ominous_banner".into()),
                )])),
            ));
            stack.added.push((
                horizon_protocol::item::component::RARITY,
                horizon_protocol::item::Component::Int(1),
            ));
        }
        // `tooltip_display`: `hide_tooltip` and the hidden components, which
        // the client's tooltip reads. The raid banner hides its layers too.
        let display = d.other("minecraft:tooltip_display");
        if display.is_some() || d.ominous_banner {
            let hide = display
                .and_then(|t| crate::save::number(t.get("hide_tooltip")))
                .is_some_and(|v| v != 0);
            let split = display
                .and_then(|t| t.get("split_lines"))
                .and_then(crate::item_data::component_bool)
                .unwrap_or(true);
            let mut hidden: Vec<i32> = match display.and_then(|t| t.get("hidden_components")) {
                Some(horizon_core::nbt::Tag::List(names)) => names
                    .iter()
                    .filter_map(|name| {
                        synced_id(
                            "minecraft:data_component_type",
                            &crate::save::text(Some(name))?,
                        )
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let layers = horizon_protocol::item::component::BANNER_PATTERNS;
            if d.ominous_banner && !hidden.contains(&layers) {
                hidden.push(layers);
            }
            stack.added.push((
                horizon_protocol::item::component::TOOLTIP_DISPLAY,
                horizon_protocol::item::Component::TooltipDisplay {
                    split,
                    hide,
                    hidden,
                },
            ));
        }
        // `painting/variant`: a reference into the synced registry.
        if let Some(id) = crate::save::text(d.other("minecraft:painting/variant")).and_then(|v| {
            synced_id(
                "minecraft:painting_variant",
                &horizon_world::datafix::dynamic::namespaced(&v),
            )
        }) {
            stack.added.push((
                horizon_protocol::item::component::PAINTING_VARIANT,
                horizon_protocol::item::Component::PaintingVariant(id),
            ));
        }
        // `sign_text_front` and `sign_text_back`: a copied sign's text, which the
        // client's own placement puts on the sign it predicts (#8102).
        for (name, kind) in [
            (
                "minecraft:sign_text_front",
                horizon_protocol::item::component::SIGN_TEXT_FRONT,
            ),
            (
                "minecraft:sign_text_back",
                horizon_protocol::item::component::SIGN_TEXT_BACK,
            ),
        ] {
            if let Some(bytes) = d.other(name).and_then(sign_text_bytes) {
                stack
                    .added
                    .push((kind, horizon_protocol::item::Component::Raw(bytes)));
            }
        }
        // A shield's `base_color`.
        if let Some(id) = d.base_color.as_deref().and_then(dye_id) {
            stack.added.push((
                horizon_protocol::item::component::BASE_COLOR,
                horizon_protocol::item::Component::Int(id),
            ));
        }
        if let Some(id) = d.map_id {
            stack.added.push((
                horizon_protocol::item::component::MAP_ID,
                horizon_protocol::item::Component::Int(id),
            ));
        }
        if d.repair_cost > 0 {
            stack.added.push((
                horizon_protocol::item::component::REPAIR_COST,
                horizon_protocol::item::Component::Int(d.repair_cost as i32),
            ));
        }
        if let Some(mode) = d.map_post_processing {
            stack.added.push((
                horizon_protocol::item::component::MAP_POST_PROCESSING,
                horizon_protocol::item::Component::Int(i32::from(mode)),
            ));
        }
        if let Some(amplifier) = d.ominous_amplifier {
            stack.added.push((
                horizon_protocol::item::component::OMINOUS_BOTTLE_AMPLIFIER,
                horizon_protocol::item::Component::Int(i32::from(amplifier)),
            ));
        }
        stack.added.extend(firework_components(d));
        // A direct instrument uses the shared holder codec. Keep references
        // typed so the protocol can remap their registry id for this peer.
        let instrument = "minecraft:instrument";
        if let Some(value) = d.other(instrument) {
            if matches!(value, horizon_core::nbt::Tag::Compound(_)) {
                stack.added.extend(described(instrument, value));
            } else if let Some(id) = tag_text(value).and_then(|name| {
                synced_id(
                    instrument,
                    &horizon_world::datafix::dynamic::namespaced(&name),
                )
            }) {
                stack.added.push((
                    horizon_protocol::item::component::INSTRUMENT,
                    horizon_protocol::item::Component::Instrument(id),
                ));
            }
        }
        // The compass's lodestone target.
        if let Some(t) = d.other("minecraft:lodestone_tracker") {
            let target = t.get("target").and_then(|g| {
                let Some(horizon_core::nbt::Tag::IntArray(pos)) = g.get("pos") else {
                    return None;
                };
                let dimension = crate::save::text(g.get("dimension"))?;
                Some((dimension, [*pos.first()?, *pos.get(1)?, *pos.get(2)?]))
            });
            let tracked = crate::save::number(t.get("tracked")).is_none_or(|v| v != 0);
            stack.added.push((
                horizon_protocol::item::component::LODESTONE_TRACKER,
                horizon_protocol::item::Component::LodestoneTracker { target, tracked },
            ));
        }
        // PotionContents: the potion by its `minecraft:potion` id, the custom
        // colour, custom effects and custom name.
        if let Some(contents) = potion_contents(d, synced_id) {
            stack
                .added
                .push((horizon_protocol::item::component::POTION_CONTENTS, contents));
        }
        // SuspiciousStewEffects: each effect by its `minecraft:mob_effect` id.
        if !d.stew_effects.is_empty() {
            let effects = d
                .stew_effects
                .iter()
                .filter_map(|(effect, duration)| {
                    let name = horizon_world::datafix::dynamic::namespaced(effect);
                    Some((synced_id("minecraft:mob_effect", &name)?, *duration))
                })
                .collect();
            stack.added.push((
                horizon_protocol::item::component::SUSPICIOUS_STEW_EFFECTS,
                horizon_protocol::item::Component::StewEffects(effects),
            ));
        }
        // A loaded crossbow's ammunition.
        if !d.charged.is_empty() {
            let charged = d
                .charged
                .iter()
                .map(|c| encode_stack(item_id, synced_id, c, blocks))
                .collect();
            stack.added.push((
                horizon_protocol::item::component::CHARGED_PROJECTILES,
                horizon_protocol::item::Component::Stacks(charged),
            ));
        }
        // `ItemContainerContents`: a shulker box's items, for its tooltip
        // (ClientContainerTooltip). The wire form is the slot count, then one
        // optional template per slot, so the guest's stack lists the same items
        // the host's holds.
        if !d.container.is_empty() {
            let slots: Vec<(i32, Stack)> = d
                .container
                .iter()
                .map(|(slot, s)| {
                    (
                        i32::from(*slot),
                        encode_stack(item_id, synced_id, s, blocks),
                    )
                })
                .collect();
            // The saved list names only the filled slots; the codec counts them
            // all, from the first to the last that holds one.
            let size = slots.iter().map(|(slot, _)| slot + 1).max().unwrap_or(0);
            let mut w = horizon_protocol::buf::Writer::new();
            w.varint(size);
            for slot in 0..size {
                let stack = slots.iter().find(|(at, _)| *at == slot).map(|(_, s)| s);
                w.bool(stack.is_some());
                if let Some(stack) = stack {
                    <horizon_protocol::item::Template as horizon_protocol::buf::Codec<Stack>>::write(
                        stack,
                        &mut w,
                    );
                }
            }
            stack.added.push((
                horizon_protocol::item::component::CONTAINER,
                horizon_protocol::item::Component::Raw(w.data),
            ));
        }
        // What a bundle holds, for its tooltip (ClientBundleTooltip); a
        // bundle's removed contents stay removed (`bundle[!bundle_contents]`).
        if d.other("!minecraft:bundle_contents").is_some() {
            stack
                .removed
                .push(horizon_protocol::item::component::BUNDLE_CONTENTS);
        } else if !d.bundle_contents.is_empty() {
            let contents = d
                .bundle_contents
                .iter()
                .map(|c| encode_stack(item_id, synced_id, c, blocks))
                .collect();
            stack.added.push((
                horizon_protocol::item::component::BUNDLE_CONTENTS,
                horizon_protocol::item::Component::Stacks(contents),
            ));
        }
        // The books a lectern shows and a guest reads.
        if !d.writable_pages.is_empty() {
            stack.added.push((
                horizon_protocol::item::component::WRITABLE_BOOK_CONTENT,
                horizon_protocol::item::Component::WritableBook {
                    pages: d.writable_pages.clone(),
                    filtered: d.writable_filtered().to_vec(),
                },
            ));
        }
        if let Some(w) = &d.written
            && w.generation <= 3
            && w.title.encode_utf16().count() <= 32
        {
            stack.added.push((
                horizon_protocol::item::component::WRITTEN_BOOK_CONTENT,
                horizon_protocol::item::Component::WrittenBook(
                    horizon_protocol::item::WrittenBook {
                        title: w.title.clone(),
                        author: w.author.clone(),
                        generation: i32::from(w.generation),
                        pages: if w.page_tags.len() == w.pages.len() {
                            w.page_tags.clone()
                        } else {
                            w.pages
                                .iter()
                                .map(|p| horizon_protocol::text::literal(p))
                                .collect()
                        },
                        resolved: w.resolved,
                        title_filtered: w.title_filtered.clone(),
                        pages_filtered: w.pages_filtered.clone(),
                    },
                ),
            ));
        }
    }
    // Keep the component's styles across integrated-server and LAN inventory sync.
    if let Some(name) = s.data().and_then(|d| d.other("minecraft:custom_name")) {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_NAME,
            horizon_protocol::item::Component::Text(name.clone()),
        ));
    }
    // Lore lines as loaded or as a server mod wrote them (a list of text
    // components), so a server menu's items can say more than their name.
    if let Some(lore_tag) = s.data().and_then(|d| d.other("minecraft:lore")) {
        let lines = match lore_tag {
            horizon_core::nbt::Tag::List(lines) => Some(lines.clone()),
            // A string is one literal line, as ComponentSerialization decodes a string tag.
            horizon_core::nbt::Tag::Compound(_) | horizon_core::nbt::Tag::String(_) => {
                Some(vec![lore_tag.clone()])
            }
            _ => None,
        };
        if let Some(lines) = lines {
            stack.added.push((
                horizon_protocol::item::component::LORE,
                horizon_protocol::item::Component::Lore(lines),
            ));
        }
    }
    if s.data()
        .is_some_and(|d| d.other("!minecraft:lore").is_some())
    {
        stack.removed.push(horizon_protocol::item::component::LORE);
    }
    // The stack's custom rarity ("common", "uncommon", "rare", "epic" or 0..=3).
    if let Some(r) = s.data().and_then(|d| d.other("minecraft:rarity")) {
        let index = match r {
            horizon_core::nbt::Tag::String(s) => match &*s.to_string_lossy() {
                "common" => Some(0),
                "uncommon" => Some(1),
                "rare" => Some(2),
                "epic" => Some(3),
                _ => None,
            },
            horizon_core::nbt::Tag::Byte(b) if (0..=3).contains(b) => Some(*b as i32),
            horizon_core::nbt::Tag::Short(s) if (0..=3).contains(s) => Some(*s as i32),
            horizon_core::nbt::Tag::Int(i) if (0..=3).contains(i) => Some(*i),
            _ => None,
        };
        if let Some(index) = index {
            stack.added.push((
                horizon_protocol::item::component::RARITY,
                horizon_protocol::item::Component::Int(index),
            ));
        }
    }
    if s.data()
        .is_some_and(|d| d.other("!minecraft:rarity").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::RARITY);
    }
    // `DataComponents.MAX_STACK_SIZE`: an int in 1..=99 on this stack, not the
    // item's default. A removed component falls back to that default.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:max_stack_size").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::MAX_STACK_SIZE);
    } else if let Some(horizon_core::nbt::Tag::Int(n)) =
        s.data().and_then(|d| d.other("minecraft:max_stack_size"))
        && (1..=99).contains(n)
    {
        stack.added.push((
            horizon_protocol::item::component::MAX_STACK_SIZE,
            horizon_protocol::item::Component::Int(*n),
        ));
    }
    // The component as loaded, so a translatable name stays one.
    if let Some(name) = s.data().and_then(|d| d.other("minecraft:item_name")) {
        stack.added.push((
            horizon_protocol::item::component::ITEM_NAME,
            horizon_protocol::item::Component::Text(name.clone()),
        ));
    }
    // The model a pack or mod picks for this stack, which the client's item model reads.
    if let Some(model) = s
        .data()
        .and_then(|d| crate::save::text(d.other("minecraft:item_model")))
    {
        stack.added.push((
            horizon_protocol::item::component::ITEM_MODEL,
            horizon_protocol::item::Component::Ident(model),
        ));
    }
    // The style a pack or mod picks for this stack's tooltip sprites.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:tooltip_style").is_some())
    {
        if !stack
            .removed
            .contains(&horizon_protocol::item::component::TOOLTIP_STYLE)
        {
            stack
                .removed
                .push(horizon_protocol::item::component::TOOLTIP_STYLE);
        }
    } else if let Some(style) = s.tooltip_style(None) {
        stack.added.push((
            horizon_protocol::item::component::TOOLTIP_STYLE,
            horizon_protocol::item::Component::Ident(style),
        ));
    }
    // `ResolvableProfile`: a player head's owner, by name, id and/or skin properties. Without it
    // the client draws a default head.
    if s.data()
        .is_some_and(|d| d.other("!minecraft:profile").is_some())
    {
        stack
            .removed
            .push(horizon_protocol::item::component::PROFILE);
    } else if let Some(profile) = s
        .data()
        .and_then(|d| d.other("minecraft:profile"))
        .and_then(profile_component)
    {
        stack
            .added
            .push((horizon_protocol::item::component::PROFILE, profile));
    }
    // Arbitrary NBT other mods and item models read back client-side
    // (`item_model.rs`'s `custom_data_at`), as vanilla's DataComponentPatch does.
    if let Some(tag @ horizon_core::nbt::Tag::Compound(_)) =
        s.data().and_then(|d| d.other("minecraft:custom_data"))
    {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_DATA,
            horizon_protocol::item::Component::Nbt(tag.clone()),
        ));
    }
    if let Some(t) = s
        .data()
        .and_then(|d| d.other("minecraft:custom_model_data"))
    {
        stack.added.push((
            horizon_protocol::item::component::CUSTOM_MODEL_DATA,
            custom_model_data(t),
        ));
    }
    stack
}

/// `ResolvableProfile.CODEC` read from its saved form (a bare name, or a compound with `name`,
/// `id` and `properties`), for its stream codec.
fn profile_component(t: &horizon_core::nbt::Tag) -> Option<horizon_protocol::item::Component> {
    if !matches!(
        t,
        horizon_core::nbt::Tag::String(_) | horizon_core::nbt::Tag::Compound(_)
    ) {
        return None;
    }
    let p = crate::entity_nbt::profile_from_nbt(t)?;
    if t.get("name").is_some() && p.name.is_none()
        || t.get("id").is_some() && p.uuid.is_none()
        || t.get("model")
            .is_some_and(|v| !matches!(tag_text(v).as_deref(), Some("slim" | "wide")))
    {
        return None;
    }
    let profile = horizon_protocol::item::Profile {
        name: p.name,
        id: p.uuid,
        properties: p
            .properties
            .into_iter()
            .map(|p| (p.name, p.value, p.signature))
            .collect(),
        skin: horizon_protocol::item::SkinPatch {
            body: p.body,
            cape: p.cape,
            elytra: p.elytra,
            slim: p.slim,
        },
    };
    crate::item_sync::valid_profile(&profile)
        .then_some(horizon_protocol::item::Component::Profile(profile))
}

/// A player on the server: its name, id and profile properties.
pub(super) type OnlineProfile = (String, u128, Vec<(String, String, Option<String>)>);

/// What Paper's `ResolvableProfile` resolution does before an item is sent: a head whose profile
/// has a name or an id but no properties takes the `textures` (and other properties) of the
/// player of that name or id who is on, so it shows their skin at once. `player` finds that
/// player by id or name (any case); the mods' property overrides are included. A head nobody on
/// the server wears is left to the client to resolve.
pub(super) fn resolve_profile(
    stack: &mut Stack,
    player: impl Fn(Option<u128>, Option<&str>) -> Option<OnlineProfile>,
) {
    for (kind, component) in &mut stack.added {
        if *kind != horizon_protocol::item::component::PROFILE {
            continue;
        }
        let horizon_protocol::item::Component::Profile(profile) = component else {
            continue;
        };
        if !profile.properties.is_empty() || (profile.name.is_none() && profile.id.is_none()) {
            continue;
        }
        if let Some((name, id, properties)) = player(profile.id, profile.name.as_deref()) {
            profile.name = Some(name);
            profile.id = Some(id);
            profile.properties = properties;
        }
    }
}

/// `CustomModelData.CODEC` read from its saved form, for its stream codec.
fn custom_model_data(t: &horizon_core::nbt::Tag) -> horizon_protocol::item::Component {
    use horizon_core::nbt::Tag;
    // NbtOps writes a list of ints or bytes as an int or byte array.
    let entries = |key: &str| -> Vec<Tag> {
        match t.get(key) {
            Some(Tag::List(l)) => l.clone(),
            Some(Tag::IntArray(a)) => a.iter().map(|v| Tag::Int(*v)).collect(),
            Some(Tag::ByteArray(a)) => a.iter().map(|v| Tag::Byte(*v as i8)).collect(),
            _ => Vec::new(),
        }
    };
    // `ARGB.as8BitChannel`.
    let channel = |v: f64| ((v as f32) * 255.0).floor() as i32 & 255;
    horizon_protocol::item::Component::CustomModelData {
        floats: entries("floats")
            .iter()
            .filter_map(|v| crate::save::float(Some(v)))
            .map(|v| v as f32)
            .collect(),
        flags: entries("flags")
            .iter()
            .filter_map(|v| crate::save::number(Some(v)))
            .map(|v| v != 0)
            .collect(),
        strings: entries("strings")
            .iter()
            .filter_map(|v| crate::save::text(Some(v)))
            .collect(),
        // `ExtraCodecs.RGB_COLOR_CODEC`: an int, or an opaque colour from three floats.
        colors: entries("colors")
            .iter()
            .filter_map(|v| match v {
                Tag::List(rgb) if rgb.len() == 3 => {
                    let c = |i: usize| crate::save::float(rgb.get(i)).map(channel);
                    Some(0xFF << 24 | c(0)? << 16 | c(1)? << 8 | c(2)?)
                }
                v => crate::save::number(Some(v)).map(|v| v as i32),
            })
            .collect(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_protocol::buf::{Codec, Reader, Writer};
    use horizon_protocol::item::{Component, component};

    fn round_trip_slot(sent: Option<Stack>) -> Stack {
        let mut writer = Writer::new();
        horizon_protocol::item::Slot::write(&sent, &mut writer);
        let mut reader = Reader::new(&writer.data);
        let received = horizon_protocol::item::Slot::read(&mut reader)
            .unwrap()
            .unwrap();
        assert_eq!(reader.remaining(), 0);
        received
    }

    /// A player head's `minecraft:profile` reaches the client: by name, by name and id with a
    /// textures property, and a head with no properties takes the skin of the player who is on.
    #[test]
    fn a_player_heads_profile_is_sent_and_resolved_from_the_player_who_is_on() {
        use horizon_core::nbt::parse_snbt;
        let stack_of = |snbt: &str| {
            let (tag, _) = parse_snbt(snbt).unwrap();
            let mut s = crate::items::ItemStack::new("minecraft:player_head", 1);
            s.data_mut().set_other("minecraft:profile", Some(tag));
            s
        };
        let head = |snbt: &str| {
            let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(snbt));
            let kinds: Vec<i32> = out.added.iter().map(|(k, _)| *k).collect();
            assert_eq!(kinds, vec![component::PROFILE], "{snbt}");
            let Component::Profile(p) = out.added.remove(0).1 else {
                panic!("{snbt}")
            };
            p
        };
        // A bare name and a name field are the same partial profile.
        for snbt in [r#""Notch""#, r#"{name:"Notch"}"#] {
            let p = head(snbt);
            assert_eq!(
                (p.name.as_deref(), p.id, p.properties.is_empty()),
                (Some("Notch"), None, true)
            );
        }
        // The textures a mod wrote, with no name or id.
        let p = head(r#"{properties:[{name:"textures",value:"abc",signature:"sig"}]}"#);
        assert_eq!((p.name, p.id), (None, None));
        assert_eq!(
            p.properties,
            vec![("textures".into(), "abc".into(), Some("sig".into()))]
        );
        // The id as an int array.
        let p = head(r#"{id:[I;1,2,3,4],name:"A"}"#);
        assert_eq!(p.id, Some(0x0000_0001_0000_0002_0000_0003_0000_0004));
        // A removal patch stays a removal.
        let mut s = crate::items::ItemStack::new("minecraft:player_head", 1);
        s.data_mut()
            .set_other("!minecraft:profile", Some(Tag::Byte(0)));
        assert_eq!(
            network_stack(&|_| 1, &|_, _| None, &s).removed,
            vec![component::PROFILE]
        );

        // Resolution: only a profile without properties is filled, by name in any case or by id.
        let on = |id: Option<u128>, name: Option<&str>| {
            let hit = id == Some(7) || name.is_some_and(|n| n.eq_ignore_ascii_case("Alex"));
            hit.then(|| {
                (
                    "Alex".to_string(),
                    7u128,
                    vec![("textures".to_string(), "skin".to_string(), None)],
                )
            })
        };
        let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(r#""aLEX""#));
        resolve_profile(&mut out, on);
        let Component::Profile(p) = &out.added[0].1 else {
            panic!()
        };
        assert_eq!((p.name.as_deref(), p.id), (Some("Alex"), Some(7)));
        assert_eq!(p.properties, vec![("textures".into(), "skin".into(), None)]);
        // Someone who is not on stays a partial profile for the client to resolve.
        let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(r#""Nobody""#));
        resolve_profile(&mut out, on);
        let Component::Profile(p) = &out.added[0].1 else {
            panic!()
        };
        assert_eq!(
            (p.name.as_deref(), p.id, p.properties.is_empty()),
            (Some("Nobody"), None, true)
        );
        // Textures a mod wrote are never replaced.
        let mut out = network_stack(
            &|_| 1,
            &|_, _| None,
            &stack_of(r#"{name:"Alex",properties:[{name:"textures",value:"mine"}]}"#),
        );
        resolve_profile(&mut out, on);
        let Component::Profile(p) = &out.added[0].1 else {
            panic!()
        };
        assert_eq!(p.properties[0].1, "mine");
    }

    /// A player told of another level is unsettled at far terrain before the packet is queued:
    /// until the tick settles it again, its requests wait and no tile is sent.
    #[test]
    fn a_respawn_unsettles_the_players_far_terrain() {
        use crate::lod_net::{Request, Service, Wire};
        #[derive(Default)]
        struct Tap(std::sync::Mutex<Vec<Vec<u8>>>);
        impl Wire for Tap {
            fn send(&self, data: Vec<u8>) {
                self.0.lock().unwrap().push(data);
            }
            fn backlog(&self) -> usize {
                0
            }
        }
        let (tx, _rx) = std::sync::mpsc::channel();
        let guest = Guest::new(
            super::Joined {
                conn: 3,
                uuid: 3,
                name: "Alex".into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                brand: "horizon".into(),
                sender: super::PlayerSender::new(tx, Default::default()),
                latency: Default::default(),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            13,
            [0.0, 64.0, 0.0],
            8,
        );
        let service = Service::with_workers(64, Vec::new(), 1);
        let tap = Arc::new(Tap::default());
        let seat = service.front().seat(3, tap.clone());
        guest.sender.set_far_seat(&seat);
        // Out of reach, so that a judged request is refused at once.
        let far_off = |id| {
            Request {
                id,
                x: 1 << 20,
                z: 0,
                stride: 1,
                approximate: false,
            }
            .encode()
        };
        let now = std::time::Instant::now();
        seat.settle([0.0; 3], "minecraft:overworld", None, None);
        seat.request(&far_off(1), now);
        assert_eq!(tap.0.lock().unwrap().len(), 1);
        guest.send(&play::Clientbound::Respawn(play::Respawn {
            spawn: play::SpawnInfo {
                dimension_type: 1,
                dimension: "minecraft:the_nether".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 32,
            },
            keep: 3,
        }));
        seat.request(&far_off(2), now);
        assert_eq!(
            tap.0.lock().unwrap().len(),
            1,
            "judged against the old level"
        );
        seat.settle([0.0; 3], "minecraft:the_nether", None, None);
        assert_eq!(tap.0.lock().unwrap().len(), 2);
        // Any other packet leaves it settled.
        guest.send(&play::Clientbound::SetTime(play::SetTime {
            game_time: 0,
            clocks: Vec::new(),
        }));
        seat.request(&far_off(3), now);
        assert_eq!(tap.0.lock().unwrap().len(), 3);
    }

    /// A consumable a client made goes out as `Consumable.STREAM_CODEC`. A byte
    /// flag is `Codec.BOOL` (non-zero is true). An unknown animation is refused.
    #[test]
    fn a_saved_consumable_is_written_as_the_stream_codec() {
        use horizon_core::nbt::parse_snbt;
        let (value, _) = parse_snbt(
            r#"{consume_seconds:3.2f,animation:"toot_horn",sound:"minecraft:block.fire.ambient",has_consume_particles:0b,on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:nausea",amplifier:7b,duration:2400,show_particles:0b,show_icon:0b}]}]}"#,
        )
        .unwrap();
        let ids = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:sound_event", "minecraft:block.fire.ambient") => Some(300),
            ("minecraft:mob_effect", "minecraft:nausea") => Some(8),
            _ => None,
        };
        let Some(horizon_protocol::item::Component::Raw(bytes)) =
            builtin_component("minecraft:consumable", &value, &ids)
        else {
            panic!("not written");
        };
        let mut w = horizon_protocol::buf::Writer::new();
        w.f32(3.2);
        w.varint(8);
        w.bool(true);
        w.varint(301);
        w.bool(false);
        w.varint(1);
        w.varint(0);
        w.varint(1);
        w.varint(8);
        w.varint(7);
        w.varint(2400);
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.f32(1.0);
        assert_eq!(bytes, w.data);
        let (defaults, _) = parse_snbt("{}").unwrap();
        let Some(horizon_protocol::item::Component::Raw(default_bytes)) =
            builtin_component("minecraft:consumable", &defaults, &ids)
        else {
            panic!("default consumable not written");
        };
        let mut dw = horizon_protocol::buf::Writer::new();
        dw.f32(1.6);
        dw.varint(1);
        dw.bool(false);
        dw.bool(true);
        dw.varint(0);
        assert_eq!(default_bytes, dw.data);
        let (unknown, _) = parse_snbt(r#"{animation:"juggle"}"#).unwrap();
        assert!(builtin_component("minecraft:consumable", &unknown, &ids).is_none());
    }

    #[test]
    fn builtin_predicate_streams_keep_typed_conjunctions_and_reject_whole_unknown_forms() {
        let ids = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:block", "minecraft:chest") => Some(245),
            ("minecraft:data_component_type", "minecraft:custom_name") => {
                Some(component::CUSTOM_NAME)
            }
            ("minecraft:data_component_predicate_type", "minecraft:custom_data") => Some(4),
            _ => None,
        };
        // Original value boundaries independently consumed by the pinned Java codecs.
        for (input, expected) in [
            (
                r#"{blocks:"minecraft:chest",nbt:"{Lock:{}}"}"#,
                "010102f50100010a0a00044c6f636b00000000",
            ),
            (
                r#"{blocks:"minecraft:chest",components:{"minecraft:custom_name":"Box"}}"#,
                "010102f50100000106080003426f7800",
            ),
            (
                r#"{blocks:"minecraft:chest",predicates:{"minecraft:custom_data":{a:1}}}"#,
                "010102f5010000000101040800057b613a317d",
            ),
        ] {
            let tag = horizon_core::nbt::parse_snbt(input).unwrap().0;
            let encoded = builtin_component("minecraft:can_break", &tag, &ids).unwrap();
            let Component::Raw(bytes) = encoded else {
                panic!("fresh encoding")
            };
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(hex, expected, "{input}");
            let mut stack = horizon_protocol::item::Stack::new(1, 1);
            stack
                .added
                .push((component::CAN_BREAK, Component::Raw(bytes)));
            let decoded = round_trip_slot(Some(stack));
            assert!(decoded.component(component::CAN_BREAK).is_some());
        }
        for input in [
            r#"{blocks:"minecraft:chest",unknown:1}"#,
            r#"{blocks:"minecraft:chest",state:{age:{min:"3",unknown:"7"}}}"#,
            r#"{blocks:"minecraft:chest",components:{"minecraft:custom_name":"Box","minecraft:damage":1}}"#,
            r#"{blocks:"minecraft:chest",predicates:{"minecraft:custom_data":{a:1},"minecraft:damage":{}}}"#,
            r#"[{blocks:"minecraft:chest"},{blocks:"minecraft:missing"}]"#,
            r#"{blocks:"minecraft:chest",nbt:"{a:1} trailing"}"#,
        ] {
            let tag = horizon_core::nbt::parse_snbt(input).unwrap().0;
            assert!(
                builtin_component("minecraft:can_break", &tag, &ids).is_none(),
                "{input}"
            );
        }
    }

    /// A `tool` or `attribute_modifiers` the writers cannot encode is left out
    /// of the packet, whole, as `can_break`'s is.
    #[test]
    fn a_tool_or_modifier_the_writers_cannot_encode_is_dropped_whole() {
        let ids = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:block", "minecraft:stone") => Some(1),
            ("minecraft:attribute", "minecraft:attack_damage") => Some(3),
            _ => None,
        };
        let parse = |snbt: &str| horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        let entry = |extra: &str| {
            format!(r#"[{{type:"attack_damage",id:"x",amount:2.0d,operation:"add_value"{extra}}}]"#)
        };
        // The forms the cases below spoil all encode.
        for (name, snbt) in [
            (
                "minecraft:tool",
                r#"{rules:[{blocks:"minecraft:stone"}]}"#.to_owned(),
            ),
            ("minecraft:attribute_modifiers", entry("")),
            (
                "minecraft:attribute_modifiers",
                entry(r#",display:{type:"override",value:"x"}"#),
            ),
        ] {
            let encoded = builtin_component(name, &parse(&snbt), &ids);
            assert!(encoded.is_some(), "{name} {snbt}");
        }
        for (name, snbt) in [
            // No rules; a rule without blocks, or with a block the registry lacks.
            ("minecraft:tool", "{}".to_owned()),
            ("minecraft:tool", "{rules:[{speed:2.0f}]}".to_owned()),
            (
                "minecraft:tool",
                r#"{rules:[{blocks:"minecraft:missing"}]}"#.to_owned(),
            ),
            // A speed that is no number; a negative wear (`NON_NEGATIVE_INT`).
            (
                "minecraft:tool",
                r#"{rules:[{blocks:"minecraft:stone",speed:"fast"}]}"#.to_owned(),
            ),
            (
                "minecraft:tool",
                "{rules:[],damage_per_block:-1}".to_owned(),
            ),
            // Not a list; an unknown attribute, operation, slot group or display type.
            ("minecraft:attribute_modifiers", "{}".to_owned()),
            (
                "minecraft:attribute_modifiers",
                entry("").replace("attack_damage", "missing"),
            ),
            (
                "minecraft:attribute_modifiers",
                entry("").replace("add_value", "multiply"),
            ),
            ("minecraft:attribute_modifiers", entry(r#",slot:"tail""#)),
            (
                "minecraft:attribute_modifiers",
                entry(r#",display:{type:"loud"}"#),
            ),
            // An entry without its modifier id; an override without its text.
            (
                "minecraft:attribute_modifiers",
                entry("").replace(r#"id:"x","#, ""),
            ),
            (
                "minecraft:attribute_modifiers",
                entry(r#",display:{type:"override"}"#),
            ),
        ] {
            let encoded = builtin_component(name, &parse(&snbt), &ids);
            assert!(encoded.is_none(), "{name} {snbt}");
        }
        // Through the stack: the bad component is neither added nor removed.
        let mut stack = ItemStack::new("minecraft:iron_pickaxe", 1);
        stack
            .data_mut()
            .set_other("minecraft:tool", Some(parse("{}")));
        let sent = stack_to_network(|_| 1, ids, &Some(stack)).unwrap();
        assert!(sent.component(component::TOOL).is_none());
        assert!(sent.removed.is_empty());
    }

    #[test]
    fn builtin_removal_markers_survive_actual_saved_stack_adoption() {
        for (name, kind) in [
            (
                "minecraft:provides_trim_material",
                component::PROVIDES_TRIM_MATERIAL,
            ),
            (
                "minecraft:provides_banner_patterns",
                component::PROVIDES_BANNER_PATTERNS,
            ),
            ("minecraft:can_place_on", component::CAN_PLACE_ON),
            ("minecraft:can_break", component::CAN_BREAK),
        ] {
            let input = Tag::compound([
                ("id", Tag::String("minecraft:stone".into())),
                ("count", Tag::Int(1)),
                (
                    "components",
                    Tag::Compound(
                        [(
                            format!("!{name}").as_str().into(),
                            Tag::Compound(Default::default()),
                        )]
                        .into(),
                    ),
                ),
            ]);
            let actual = horizon_items::item_nbt::item_from_nbt(&input).unwrap();
            assert!(actual.data().unwrap().other(&format!("!{name}")).is_some());
            let sent = stack_to_network(|_| 1, |_, _| None, &Some(actual)).unwrap();
            assert_eq!(sent.removed, [kind]);
            assert!(sent.added.is_empty());
        }
    }

    #[test]
    fn built_in_and_unmodelled_removals_round_trip_through_the_peer_registry() {
        let mut item = ItemStack::new("minecraft:stone", 1);
        for id in [
            "minecraft:unbreakable",
            "minecraft:item_model",
            "example:unmodelled",
        ] {
            item.data_mut().set_other(id, None);
            item.data_mut()
                .set_other(&format!("!{id}"), Some(Tag::Compound(Default::default())));
        }
        let sent = stack_to_network(
            |_| 1,
            |registry, name| {
                assert_eq!(registry, "minecraft:data_component_type");
                match name {
                    "minecraft:unbreakable" => Some(4),
                    "minecraft:item_model" => Some(10),
                    "example:unmodelled" => Some(300),
                    _ => None,
                }
            },
            &Some(item),
        );
        let mut received = round_trip_slot(sent);
        received.removed.sort_unstable();
        assert_eq!(received.removed, [4, 10, 300]);
        assert!(received.added.is_empty());
    }

    #[test]
    fn lore_lines_reach_the_client() {
        let lines = vec![
            Tag::compound([("text", Tag::String("Buy 400".into()))]),
            Tag::compound([
                ("text", Tag::String("▲ 2.0%".into())),
                ("color", Tag::String("green".into())),
            ]),
        ];
        let mut item = ItemStack::new("minecraft:diamond", 1);
        item.data_mut()
            .other
            .push(("minecraft:lore".into(), Tag::List(lines.clone())));
        let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
        let received = round_trip_slot(sent);
        assert_eq!(
            received.component(component::LORE),
            Some(&Component::Lore(lines))
        );
    }

    #[test]
    fn a_saved_glider_reaches_the_client() {
        let mut item = ItemStack::new("minecraft:diamond_chestplate", 1);
        item.data_mut()
            .set_other("minecraft:glider", Some(Tag::Compound(Default::default())));
        let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
        let received = round_trip_slot(sent);
        // A unit component: the client reads its presence (`glider_and_slot`).
        assert!(received.component(component::GLIDER).is_some());
    }

    #[test]
    fn rarity_reaches_the_client() {
        let mut item = ItemStack::new("minecraft:stick", 1);
        item.data_mut()
            .set_other("minecraft:rarity", Some(Tag::String("epic".into())));
        let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
        let received = round_trip_slot(sent);
        assert_eq!(
            received.component(component::RARITY),
            Some(&Component::Int(3))
        );
    }

    #[test]
    fn styled_custom_name_survives_inventory_sync() {
        let name = Tag::compound([
            ("text", Tag::String("Red".into())),
            ("color", Tag::String("#ff0000".into())),
            ("italic", Tag::Byte(0)),
        ]);
        let mut item = ItemStack::new("minecraft:stick", 1);
        item.data_mut().custom_name = Some(name.clone());
        let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
        let received = round_trip_slot(sent);
        assert_eq!(
            received.component(component::CUSTOM_NAME),
            Some(&Component::Text(name))
        );
    }

    #[test]
    fn a_stacks_tooltip_display_reaches_the_client() {
        let synced_id = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:data_component_type", "minecraft:enchantments") => {
                Some(component::ENCHANTMENTS)
            }
            ("minecraft:data_component_type", "minecraft:lore") => Some(component::LORE),
            _ => None,
        };
        let mut pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
        assert_eq!(
            stack_to_network(|_| 7, synced_id, &Some(pickaxe.clone()))
                .unwrap()
                .component(component::TOOLTIP_DISPLAY),
            None
        );
        pickaxe.data_mut().set_other(
            "minecraft:tooltip_display",
            Some(Tag::compound([
                ("hide_tooltip", Tag::Byte(1)),
                (
                    "hidden_components",
                    Tag::List(vec![
                        Tag::String("minecraft:enchantments".into()),
                        Tag::String("minecraft:not_a_component".into()),
                        Tag::String("minecraft:lore".into()),
                    ]),
                ),
            ])),
        );
        let sent = stack_to_network(|_| 7, synced_id, &Some(pickaxe)).unwrap();
        assert_eq!(
            sent.component(component::TOOLTIP_DISPLAY),
            Some(&Component::TooltipDisplay {
                split: true,
                hide: true,
                hidden: vec![component::ENCHANTMENTS, component::LORE],
            })
        );
        // The raid captain's banner adds its hidden layers to the stack's own.
        let mut banner = ItemStack::new("minecraft:white_banner", 1);
        banner.data_mut().ominous_banner = true;
        banner.data_mut().set_other(
            "minecraft:tooltip_display",
            Some(Tag::compound([(
                "hidden_components",
                Tag::List(vec![Tag::String("minecraft:lore".into())]),
            )])),
        );
        let sent = stack_to_network(|_| 7, synced_id, &Some(banner)).unwrap();
        assert_eq!(
            sent.component(component::TOOLTIP_DISPLAY),
            Some(&Component::TooltipDisplay {
                split: true,
                hide: false,
                hidden: vec![component::LORE, component::BANNER_PATTERNS],
            })
        );
    }

    #[test]
    fn potions_go_as_potion_registry_ids() {
        let synced_id = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:potion", "minecraft:swiftness") => Some(14),
            _ => None,
        };
        let potion = ItemStack::new("minecraft:splash_potion", 1).with_potion("swiftness");
        let stack = stack_to_network(|_| 7, synced_id, &Some(potion)).unwrap();
        assert_eq!(
            stack.component(component::POTION_CONTENTS),
            Some(&Component::Potion {
                potion: Some(14),
                color: None,
                rest: Vec::new(),
            })
        );
    }

    #[test]
    fn custom_potion_contents_reach_the_client() {
        let synced_id = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:mob_effect", "minecraft:speed") => Some(1),
            _ => None,
        };
        let send = |potion: &ItemStack| {
            stack_to_network(|_| 7, synced_id, &Some(potion.clone()))
                .unwrap()
                .component(component::POTION_CONTENTS)
                .cloned()
        };
        let mut potion = ItemStack::new("minecraft:potion", 1);
        assert_eq!(send(&potion), None);
        // Only a colour: no type, no effects.
        potion.data_mut().potion_extra = vec![("custom_color".into(), Tag::Int(0x00FF_8800))];
        assert_eq!(
            send(&potion),
            Some(Component::Potion {
                potion: None,
                color: Some(0x00FF_8800),
                rest: Vec::new(),
            })
        );
        // A colour, an effect for 600 ticks whose saved unsigned amplifier
        // byte is 200 (the default particles and icon), an effect the
        // connection has no id for, and a name: with no type.
        let effect = |id: &str| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("amplifier", Tag::Byte(-56)),
                ("duration", Tag::Int(600)),
            ])
        };
        potion.data_mut().potion_extra = vec![
            ("custom_color".into(), Tag::Int(0x00FF_8800)),
            (
                "custom_effects".into(),
                Tag::List(vec![effect("minecraft:speed"), effect("minecraft:unknown")]),
            ),
            ("custom_name".into(), Tag::String("Tea".into())),
        ];
        // `PotionContents.STREAM_CODEC`: the effects (id, amplifier, duration,
        // ambient, particles, icon, no hidden effect) then the optional name.
        let mut tail = Writer::new();
        tail.varint(1);
        for v in [1, 200, 600] {
            tail.varint(v);
        }
        for b in [false, true, true, false] {
            tail.bool(b);
        }
        tail.bool(true);
        tail.string("Tea");
        assert_eq!(
            send(&potion),
            Some(Component::Potion {
                potion: None,
                color: Some(0x00FF_8800),
                rest: tail.data,
            })
        );
    }

    #[test]
    fn trims_go_as_synced_registry_references() {
        let mut chestplate = ItemStack::new("minecraft:diamond_chestplate", 1);
        chestplate.data_mut().trim = Some(("minecraft:gold".into(), "coast".into()));
        let synced_id = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:trim_material", "minecraft:gold") => Some(4),
            ("minecraft:trim_pattern", "minecraft:coast") => Some(1),
            _ => None,
        };
        let stack = stack_to_network(|_| 7, synced_id, &Some(chestplate.clone())).unwrap();
        assert_eq!(
            stack.component(component::TRIM),
            Some(&Component::Trim {
                material: 4,
                pattern: 1
            })
        );
        // A name the connection's registry lacks sends no trim.
        chestplate.data_mut().trim = Some(("minecraft:x".into(), "coast".into()));
        let stack = stack_to_network(|_| 7, synced_id, &Some(chestplate)).unwrap();
        assert_eq!(stack.component(component::TRIM), None);
    }

    #[test]
    fn goat_horns_send_their_instrument_by_registry_id() {
        let mut horn = ItemStack::new("minecraft:goat_horn", 1);
        horn.data_mut().other.push((
            "minecraft:instrument".into(),
            horizon_core::nbt::Tag::String("minecraft:sing_goat_horn".into()),
        ));
        let synced_id = |registry: &str, name: &str| match (registry, name) {
            ("minecraft:instrument", "minecraft:sing_goat_horn") => Some(1),
            _ => None,
        };
        let stack = stack_to_network(|_| 7, synced_id, &Some(horn)).unwrap();
        assert_eq!(
            stack.component(component::INSTRUMENT),
            Some(&Component::Instrument(1))
        );
    }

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

    #[test]
    fn a_player_handle_keeps_its_identity_when_respawn_resets_the_body() {
        use mod_api::{__private::game::player_ref, EntityRef, WorldEpoch};
        let mut guest = guest_at([0.5, 64.0, 0.5]);
        guest.death_time = 20;
        guest.death_canceled = true;
        let epoch = WorldEpoch::new(7);
        let before = player_ref(EntityRef::new(epoch, guest.entity_id as u32), guest.uuid);

        // This is the respawn reset, with no motion/resources needed for identity.
        let _ = guest.new_body(false);
        let after = player_ref(EntityRef::new(epoch, guest.entity_id as u32), guest.uuid);
        assert_eq!(before, after);
        assert_eq!(guest.death_time, 0);
        assert!(!guest.death_canceled);
    }

    #[test]
    fn the_client_has_loaded_once_it_says_so_or_after_60_ticks_and_not_while_dead() {
        let mut g = guest_at([0.0; 3]);
        assert!(!g.client_loaded());
        g.load_timeout -= 59;
        assert!(!g.client_loaded());
        g.load_timeout -= 1;
        assert!(g.client_loaded());
        g.dead = true;
        assert!(!g.client_loaded());
    }

    #[test]
    fn a_dead_player_leaves_its_vehicle_when_its_body_is_removed() {
        let mut g = guest_at([0.5, -120.0, 0.5]);
        g.vehicle = Some(7);
        g.vehicle_good = Some([0.5, -120.0, 0.5]);
        g.dead = true;
        // LivingEntity.tickDeath: the body sits in the boat for 19 ticks...
        for tick in 1..20 {
            assert!(!g.tick_death(), "tick {tick}");
            assert_eq!(g.vehicle, Some(7), "tick {tick}");
        }
        // ...then remove(KILLED)'s setRemoved stops its riding, so the
        // respawned player is not put back into the boat.
        assert!(g.tick_death());
        assert_eq!((g.vehicle, g.vehicle_good), (None, None));
    }

    #[test]
    fn a_block_action_must_be_within_reach() {
        let context = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            Arc::new(horizon_world::native_load_context::LoadInputs::new(
                Default::default(),
                std::path::PathBuf::new(),
            )),
            [],
        )
        .loop_context(horizon_world::native_load_context::LoopSide::Server, []);
        let mut g = guest_at([0.5, 64.0, 0.5]);
        // Survival (4.5 + 1 from the eyes): five blocks off horizontally,
        // not one further.
        assert!(g.may_reach_block(&context, [5, 64, 0]));
        assert!(!g.may_reach_block(&context, [6, 64, 0]));
        // Creative's 5.0 reaches one block further.
        g.game_mode = CREATIVE;
        assert!(g.may_reach_block(&context, [6, 64, 0]));
        assert!(!g.may_reach_block(&context, [7, 64, 0]));
        // With no body yet the sneak flag gives the eye height: a block at
        // the edge above is gone once crouched.
        g.game_mode = SURVIVAL;
        assert!(g.may_reach_block(&context, [0, 71, 0]));
        g.sneaking = true;
        assert!(!g.may_reach_block(&context, [0, 71, 0]));
    }

    #[test]
    fn block_interaction_range_hook_extends_and_shortens_per_block() {
        crate::native_client_hooks::test_hooks::install();
        let settings =
            std::env::temp_dir().join(format!("horizon-block-reach-test-{}", std::process::id()));
        let file = settings.join("rules_mod").join("reach");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "1").unwrap();
        let inputs = Arc::new(horizon_world::native_load_context::LoadInputs::new(
            Default::default(),
            settings,
        ));
        let context = horizon_world::native_load_context::LoadContext::new(
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
            inputs,
            [],
        )
        .loop_context(
            horizon_world::native_load_context::LoopSide::Server,
            ["rules_mod"],
        );

        let g = guest_at([0.5, 64.0, 0.5]);
        // Hook extends reach to [10, 64, 0] and refuses [2, 64, 0], leaving others unchanged.
        assert!(g.may_reach_block(&context, [10, 64, 0]));
        assert!(!g.may_reach_block(&context, [10, 64, 1]));
        assert!(!g.may_reach_block(&context, [2, 64, 0]));
        assert!(g.may_reach_block(&context, [3, 64, 0]));
        assert!(g.within_interaction_range(&context, [10, 64, 0], 4.0));
        assert!(!g.within_interaction_range(&context, [10, 64, 1], 4.0));
        assert!(!g.within_interaction_range(&context, [2, 64, 0], 4.0));
    }

    /// `within_block_range` reads the guest's `BLOCK_INTERACTION_RANGE`
    /// attribute, not the survival/creative defaults `may_reach_block`
    /// falls back to without a body: a modified range reaches further at
    /// the same buffer.
    #[test]
    fn within_block_range_reads_the_guests_block_interaction_range() {
        let Some((_assets, resources)) = resources() else {
            return;
        };
        let mut g = guest_at([0.5, 64.0, 0.5]);
        // Survival (4.5 + 1 from the eyes): five blocks off horizontally,
        // not one further.
        assert!(g.within_block_range([5, 64, 0], 1.0));
        assert!(!g.within_block_range([6, 64, 0], 1.0));
        // `/attribute ... block_interaction_range base set 9`.
        let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
        set_base(&mut m, "minecraft:block_interaction_range", 9.0);
        g.motion = Some(Box::new(m));
        assert!(g.within_block_range([10, 64, 0], 1.0));
        assert!(!g.within_block_range([11, 64, 0], 1.0));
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

    /// A shulker box's `minecraft:container` crosses to a guest, so its
    /// tooltip can list the items it holds (#2979).
    #[test]
    fn shulker_contents_survive_inventory_sync() {
        let name = Tag::compound([("text", Tag::String("Gold bit".into()))]);
        let mut inner = ItemStack::new("minecraft:diamond", 2);
        inner.data_mut().custom_name = Some(name);
        let mut boxed = ItemStack::new("minecraft:shulker_box", 1);
        boxed.data_mut().container = vec![(0, inner)];
        let id = |name: &str| if name.ends_with(":diamond") { 22 } else { 7 };

        let sent = stack_to_network(id, |_, _| None, &Some(boxed));
        let received = round_trip_slot(sent);

        let Some(Component::Raw(bytes)) = received.component(component::CONTAINER) else {
            panic!("the stack carried no container component");
        };
        // ItemContainerContents.STREAM_CODEC: the slot count, then one
        // optional template per slot.
        let mut r = Reader::new(bytes);
        assert_eq!(r.count(256).unwrap(), 1);
        assert!(r.bool().unwrap());
        let template = horizon_protocol::item::Template::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!((template.item, template.count), (22, 2));
        assert!(matches!(
            template.component(component::CUSTOM_NAME),
            Some(Component::Text(_))
        ));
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

    fn assert_dims(got: Dimensions, want: (f32, f32, f32), what: &str) {
        let close = |a: f32, b: f32| (a - b).abs() <= 1e-5 * b.abs().max(1.0);
        assert!(
            close(got.width, want.0) && close(got.height, want.1) && close(got.eye_height, want.2),
            "{what}: {got:?}, want {want:?}"
        );
    }

    /// `ServerPlayer.restoreFrom(old, false)` takes the base values
    /// (`assignBaseValues`), then `setHealth(getMaxHealth())`: a player whose
    /// max health base was set comes back with that much, not 20, and a
    /// permanent modifier (`/attribute ... modifier add`) does not count, as
    /// it stays with the dead body. The attribute's range is 1..1024.
    #[test]
    fn a_respawned_player_has_the_max_health_of_their_base_values() {
        use horizon_world::attributes::{Modifier, Operation};
        let Some((_assets, resources)) = resources() else {
            return;
        };
        for (base, bonus, want) in [
            (40.0, 0.0, 40.0),
            (10.0, 0.0, 10.0),
            (20.0, 20.0, 20.0),
            (0.0, 0.0, 1.0),
            (2048.0, 0.0, 1024.0),
        ] {
            let mut g = guest_at([0.5, 64.0, 0.5]);
            let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
            set_base(&mut m, "minecraft:max_health", base);
            let key = m.attributes.key("minecraft:max_health").unwrap();
            let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
            let bonus = Modifier::new("test:bonus", bonus, Operation::AddValue).unwrap();
            m.attributes
                .edit(&handle, |a, o| a.add_permanent(bonus, o))
                .unwrap();
            g.motion = Some(Box::new(m));
            assert!(g.new_body(false).is_some());
            assert_eq!(g.respawn_health(&resources), want, "base {base}");
        }
        // No body to take anything from: the default.
        let g = guest_at([0.5, 64.0, 0.5]);
        assert_eq!(g.respawn_health(&resources), 20.0);
    }

    /// #3684: a glide the client announced (`START_FALL_FLYING`) is the
    /// player's pose before its body's own tick has taken it: the box in
    /// between is the gliding one at the player's scale, not at scale 1 (a
    /// 0.6 box on a player 0.1 or 2 times as big sent them back from a wall).
    #[test]
    fn a_glide_announced_before_the_body_ticks_has_the_scaled_box() {
        let Some((_assets, resources)) = resources() else {
            return;
        };
        for (scale, side) in [(0.1_f64, 0.06_f32), (2.0, 1.2)] {
            let mut g = guest_at([0.5, 64.0, 0.5]);
            let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
            set_base(&mut m, "minecraft:scale", scale);
            m.set_pose(Pose::Standing).unwrap();
            g.motion = Some(Box::new(m));
            g.fall_flying = true;
            assert_eq!(g.pose(), Pose::FallFlying);
            assert_ne!(g.motion.as_ref().unwrap().pose, Pose::FallFlying);
            let d = g.dimensions();
            assert_dims(
                d,
                (side, side, side * (0.4 / 0.6)),
                &format!("scale {scale}"),
            );
        }
    }

    /// `body_extent()` is the stored body's largest reach from the feet (1.8 without a body): what a splash potion
    /// widens its search by.
    #[test]
    fn body_extent_follows_the_stored_body() {
        let Some((_assets, resources)) = resources() else {
            return;
        };
        let mut g = guest_at([0.5, 64.0, 0.5]);
        assert_eq!(g.body_extent(), 1.8);
        let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
        set_base(&mut m, "minecraft:scale", 2.0);
        m.set_pose(Pose::Standing).unwrap();
        g.motion = Some(Box::new(m));
        assert!((g.body_extent() - 3.6).abs() < 1e-5, "{}", g.body_extent());
    }

    #[test]
    fn told_selected_records_the_predicted_drop() {
        use crate::lan::PlayerSender;
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn: 2,
                uuid: 2,
                name: "Dropper".into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [0.5, 64.0, 0.5],
            0,
        );
        guest.selected = 3;
        guest.inventory[3] = Some(ItemStack::new("minecraft:netherrack", 63));
        guest.told_selected();
        // Dropping one is already known to the client (63); the pickup that
        // refills the slot must then differ from `menu_sent` and be sent.
        assert_eq!(guest.menu_sent[39].as_ref().map(|s| s.count), Some(63));
        guest.inventory[3].as_mut().unwrap().count = 64;
        assert_ne!(guest.menu_sent[39], guest.menu_slot(39));
    }

    #[test]
    fn guest_body_yaw_survives_dimension_transfer_and_resets_on_respawn() {
        let mut guest = guest_at([0.5, 64.0, 0.5]);
        assert_eq!(guest.body_yaw, 0.0);
        guest.body_yaw = 412.5;
        let _ = guest.new_body(true);
        assert_eq!(guest.body_yaw, 412.5);
        let _ = guest.new_body(false);
        assert_eq!(guest.body_yaw, 0.0);
    }

    #[test]
    fn guest_tick_head_turn_clamps_body_yaw_within_head_limit() {
        let mut guest = guest_at([0.5, 64.0, 0.5]);
        guest.yaw = 180.0;
        guest.tick_head_turn(false);
        assert_eq!(guest.body_yaw, -130.0);

        // Within the 50-degree deadband, body_yaw stays unchanged.
        guest.yaw = 0.0;
        guest.body_yaw = 30.0;
        guest.tick_head_turn(false);
        assert_eq!(guest.body_yaw, 30.0);

        // Blocking tightens Player.getMaxHeadRotationRelativeToBody to 15 degrees.
        guest.tick_head_turn(true);
        assert_eq!(guest.body_yaw, 15.0);

        // A mod-assigned body_yaw beyond 50 degrees is pulled back to the limit.
        guest.yaw = 0.0;
        guest.body_yaw = 412.5;
        guest.tick_head_turn(false);
        assert_eq!(guest.body_yaw, 410.0);
    }

    /// Respawn, dimension change and reconnect clear the last-sent exhaustion so the
    /// next vitals pass sends it again. Production reset paths call
    /// [`Guest::reset_sent_exhaustion`].
    #[test]
    fn resetting_sent_exhaustion_asks_for_another_send() {
        let mut guest = guest_at([0.5, 64.0, 0.5]);
        assert_eq!(guest.sent_exhaustion, None);
        guest.sent_exhaustion = Some(1.25);
        assert!(!horizon_protocol::exhaustion_sync::changed(
            guest.sent_exhaustion,
            1.25
        ));
        guest.reset_sent_exhaustion();
        assert!(horizon_protocol::exhaustion_sync::changed(
            guest.sent_exhaustion,
            1.25
        ));
    }
}
