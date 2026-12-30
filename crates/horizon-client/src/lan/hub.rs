//! The play state of a hosted world (PlayerList, ServerGamePacketListenerImpl,
//! ChunkMap, PlayerChunkSender): admits the players the connection threads
//! hand over, sends them the level (chunks, time, weather, entities, player
//! list), keeps their views up to date as blocks and entities change, and
//! turns what they send into events for the gameplay code. It runs on the
//! game thread inside the tick, only when the world is open to the network.
use super::{
    Lan, NetEvent, SystemLine,
    chunk_watch::{ChunkWatchKind, ChunkWatchLog},
    chunks::ChunkEncoder,
    data::SyncData,
    entity::{Entities, EntityState},
    equipment_cache,
    guest::{Guest, InboxItem, SentEffect, TickMovement, stack_with_blocks},
    pullback::Cause,
};
use crate::{
    chunk::Chunk,
    collisions::SceneCollisions,
    effects::{EffectInstance, PlayerEffects},
    items::ItemStack,
    text::Text,
    world::World,
};
use horizon_core::random::LegacyRandom;
use horizon_protocol::ids::play::clientbound as ids;
use horizon_protocol::{
    entity_data::{Particle, ParticleData, Value, encode_optional_unsigned_int, serializer},
    exhaustion_sync,
    packets::play::{self, Clientbound as C, Serverbound as S},
    text::{literal, translatable},
};
use std::sync::{Arc, Mutex, Weak, atomic::Ordering};
use {
    horizon_core::nbt::{JavaString, Tag},
    horizon_mod_runtime::attachments::Holder,
    horizon_world::{
        block_collision::BlockCollisionRegistry, native_load_context::LoopContext,
        world_movement::in_range_of_ground,
    },
};

mod activity;
/// GameEvent types (ClientboundGameEventPacket).
pub mod advancements;
mod block_changes;
pub mod chat;
mod chunk_refs;
mod disguise;
pub mod word_list;
pub use word_list::SharedChatGuard;
mod fake_kicks;
pub(super) mod ghost_blocks;
mod heard_packet;
mod item_particles;
mod joined;
pub(super) mod mob_flow;
mod move_collision;
mod moves;
pub mod passage_cross;
mod pending_move;
mod raw_inbox;
mod selector_sync;
mod spawn_info;
mod tab_list;
pub(super) mod terrain;
mod vehicle_effects;
mod view_center;
use advancements::AdvancementOwners;
use chat::yellow_names;
use heard_packet::HeardPacket;
pub use pending_move::{
    Accepted, Hearing, MOVE_PACKET_BUDGET, MOVE_PACKET_QUEUE, MovePacket, PendingMove,
};
use raw_inbox::{PacketDrain, yield_raw};
pub(super) use tab_list::TabState;
pub use vehicle_effects::VehicleEffect;
pub use view_center::ViewCenterRefusal;
pub mod game_event {
    pub const NO_RESPAWN_BLOCK_AVAILABLE: u8 = 0;
    pub const START_RAINING: u8 = 1;
    pub const STOP_RAINING: u8 = 2;
    pub const CHANGE_GAME_MODE: u8 = 3;
    pub const RAIN_LEVEL: u8 = 7;
    pub const THUNDER_LEVEL: u8 = 8;
    pub const GUARDIAN_ELDER_EFFECT: u8 = 10;
    pub const IMMEDIATE_RESPAWN: u8 = 11;
    pub const LIMITED_CRAFTING: u8 = 12;
    pub const LEVEL_CHUNKS_LOAD_START: u8 = 13;
}

/// User-space outbound backlog at which chunk batches pause completely.
const CHUNK_BACKPRESSURE_BYTES: usize = 256 << 10;
/// User-space outbound backlog at which chunk batches throttle to small single-batch steps.
const CHUNK_THROTTLE_BYTES: usize = 64 << 10;
/// Excess unanswered per-tick pings (above the connection's observed RTT floor) at which chunk
/// batches pause so the end-to-end TCP/proxy buffer can drain.
const CHUNK_BACKPRESSURE_PINGS: u64 = 12;
/// Excess unanswered per-tick pings at which chunk batches throttle to one small batch in flight.
const CHUNK_THROTTLE_PINGS: u64 = 6;
/// Maximum chunks per batch while a network link shows moderate queue buildup.
const CHUNK_THROTTLE_BATCH: usize = 4;
/// Chebyshev chunk-distance jump treated as a teleport / view reset for chunk pacing.
const CHUNK_TELEPORT_JUMP_DISTANCE: i32 = 4;
/// Vanilla initial chunks-per-tick ceiling before ACK-driven slow-start ramps up.
const CHUNK_INITIAL_PER_TICK: f32 = 9.0;
/// Maximum multiplicative step per `ChunkBatchReceived` ACK on network links so a single small
/// batch cannot jump immediately from 9 to 64 chunks in one tick.
const CHUNK_MAX_RATE_GROWTH: f32 = 2.0;
/// `PlayerChunkSender.MAX_CHUNKS_PER_TICK`: the most a vanilla client is sent in a tick, whatever it asks for.
const MAX_CHUNKS_PER_TICK: f32 = 64.0;
/// The most a Horizon client is sent in a tick, while the far ring says the server has time to spare
/// (`Far::spare`). The rate it asks for and its link set the pace; the rate is the client's word, so this
/// keeps one that asks for anything well inside the bytes a connection may have waiting.
const HORIZON_MAX_CHUNKS_PER_TICK: f32 = 512.0;
/// The single-player game's own pace (the memory connection). The view arrives in batches this size, so
/// loading a saved world is not held to 64 columns a tick: at render distance 32 that alone takes two
/// seconds. Nothing in normal travel reaches either figure.
const MEMORY_CHUNKS_PER_TICK: f32 = 128.0;

fn chunk_excess_pings(g: &Guest) -> u64 {
    let unanswered = g.record.as_deref().map_or(0, |r| r.unanswered());
    unanswered.saturating_sub(g.chunk_baseline_pings.unwrap_or(0))
}

fn chunk_is_throttled(g: &Guest) -> bool {
    g.address != super::conn::MEMORY_ADDRESS
        && (g.sender.pending.load(std::sync::atomic::Ordering::Relaxed) >= CHUNK_THROTTLE_BYTES
            || chunk_excess_pings(g) >= CHUNK_THROTTLE_PINGS)
}

/// Maximum number of chunks the next batch may carry for `g`, or `None` when outbound congestion
/// (user-space queue depth or end-to-end unanswered ping backlog above the link's RTT floor)
/// should pause sending another batch. Memory connections are never throttled.
pub(super) fn chunk_pacing_cap(g: &Guest) -> Option<usize> {
    if g.address == super::conn::MEMORY_ADDRESS {
        return Some(usize::MAX);
    }
    let pending = g.sender.pending.load(std::sync::atomic::Ordering::Relaxed);
    let excess = chunk_excess_pings(g);
    if pending >= CHUNK_BACKPRESSURE_BYTES || excess >= CHUNK_BACKPRESSURE_PINGS {
        return None;
    }
    if pending >= CHUNK_THROTTLE_BYTES || excess >= CHUNK_THROTTLE_PINGS {
        if g.unacknowledged >= 1 {
            return None;
        }
        return Some(CHUNK_THROTTLE_BATCH);
    }
    Some(usize::MAX)
}

fn initial_recipe_book_packets(sync: &SyncData, book: &crate::recipe_book::Settings) -> [C; 2] {
    let settings = (0..4)
        .flat_map(|b| [u8::from(book.open[b]), u8::from(book.filtering[b])])
        .collect();
    [
        raw(ids::RECIPE_BOOK_SETTINGS, settings),
        raw(
            ids::RECIPE_BOOK_ADD,
            sync.advancements.initial_recipe_book(book, sync),
        ),
    ]
}

// exhaustive: engine-owned configuration, constructed by the game and its network fixtures;
// not a mod API value.
#[derive(Clone, Debug)]
pub struct HubConfig {
    pub default_game_mode: i32,
    pub guest_commands: bool,
    pub force_game_mode: bool,
    pub hardcore: bool,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub dimension: String,
    /// `MinecraftServer.allowFlight`: true except on a dedicated server whose
    /// `allow-flight` is off.
    pub allow_flight: bool,
    pub seed: i64,
    pub max_players: usize,
    /// An integrated server: the owner's level from `ops`, the others' from Allow Commands
    /// and the guests' command access, and the integrated-only commands. Otherwise a
    /// dedicated server: operators from `ops`, the dedicated-only commands.
    pub integrated: bool,
    /// The shapes of the world's levels (their dimension types).
    pub levels: crate::chunk::LevelShapes,
    /// The own seeds of the runtime levels a mod opened with one, by id; the world's seed for
    /// the others. Reopening with a new seed can reuse the same level shapes.
    pub level_seeds: std::collections::BTreeMap<String, i64>,
}

/// What the other players see of a player's body besides sneaking and
/// sprinting: the pose and the rest of `Entity.DATA_SHARED_FLAGS_ID`.
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyFlags {
    /// `Entity.isFallFlying`: gliding with elytra.
    pub gliding: bool,
    /// `Entity.isSwimming` (the swimming flag).
    pub swimming: bool,
    /// The swimming pose of a player crawling under a block.
    pub crawling: bool,
    /// The crouching pose, held without sneaking under a low ceiling.
    pub crouching: bool,
    /// `LivingEntity.isAutoSpinAttack`: Riptide's spin.
    pub spin_attack: bool,
    /// Mod-held pose (`EntityRef::set_pose` with `hold = true`): takes precedence over desired pose.
    pub held_pose: Option<crate::pose::Pose>,
    /// `Entity.isOnFire`.
    pub on_fire: bool,
    /// `Entity.isInvisible`: the invisibility effect.
    pub invisible: bool,
    /// The glowing effect.
    pub glowing: bool,
}

/// Everything the hub needs from the game for one tick.
pub struct TickCtx<'a> {
    /// The active level's generator sea level (`CommonPlayerSpawnInfo`).
    pub sea_level: i32,
    pub world: &'a mut World,
    pub entities: &'a [EntityState],
    pub next_entity: &'a mut u32,
    /// Where new players appear.
    pub spawn: [f64; 3],
    /// Rotation of the world spawn sent by PlayerList.sendLevelInfo.
    pub spawn_angle: [f32; 2],
    /// The world spawn's dimension (`RespawnData.dimension`), sent with it.
    pub spawn_dimension: &'a str,
    pub difficulty: i32,
    pub difficulty_locked: bool,
    /// The overworld clock's speed (0 when the day does not advance).
    pub clock_rate: f32,
    /// TickRateManager: the tick rate and whether the game is frozen.
    pub tick_rate: f32,
    pub tick_frozen: bool,
    /// The last step command's broadcast and the remaining ticks for joins.
    pub tick_steps: crate::clock::StepState,
    /// Block collisions, for ServerGamePacketListenerImpl's moved-wrongly
    /// check (none: moves are not checked against blocks).
    pub collision: Option<&'a BlockCollisionRegistry>,
    /// The level's world border (PlayerList.sendLevelInfo sends it).
    pub border: &'a crate::worldborder::WorldBorder,
    /// The level's columns still being generated: a column is sent once
    /// each neighbour is loaded or a decorated proto chunk (#4294). None:
    /// every column there is is loaded.
    pub streaming: Option<&'a crate::streaming::Streaming>,
}

/// `Level.isRaining` for a level named `dimension` whose world is `world`:
/// `canHaveWeather() && (double) getRainLevel(1.0) > 0.2`, where
/// can-have-weather is sky light, no ceiling and not the End. The widening
/// matters at the threshold: `(double) 0.2f` is above the double `0.2`, so a
/// rain level of exactly `0.2f` already rains (the `level_raining` harness).
pub fn level_is_raining(dimension: &str, world: &World) -> bool {
    world.shape.sky_light
        && !world.shape.has_ceiling
        && dimension != "minecraft:the_end"
        && f64::from(world.weather.rain_level.1) > 0.2
}

/// What the gameplay code has to do for a guest.
pub enum HostEvent {
    /// Release input reservations only after this segment has finished in Game.
    InputCredits(Vec<crate::net::ingress::ReceiveLease<NetEvent>>),
    RawPayload(Box<crate::raw_payloads::Delivery>),
    /// A guest entered the world; load their saved state.
    Joined(u32),
    /// A guest left (state to save, entities to drop).
    Left(Box<Guest>),
    Packet(u32, Box<S>),
    /// `handleClientTickEnd`'s movement reset, queued behind the packets that came
    /// before it: a `MoveVehicle` the game dispatches after the drain sets the rider's
    /// known movement first, and the reset keeps it for that tick (vanilla runs both
    /// handlers in packet order on the main thread). The position flag and the
    /// anticheat's tick end stay in the hub's drain, where no queued move bears on them.
    /// A player's own moves are made in the hub's drain, ahead of the queue, so its tick end
    /// carries the known movement that tick ended with. A rider's has none.
    TickEnd(u32, Option<TickMovement>),
    /// A guest sent new client information: the values before and after, for the mods.
    ClientInformation(
        u32,
        Box<horizon_protocol::packets::configuration::ClientInformation>,
        Box<horizon_protocol::packets::configuration::ClientInformation>,
    ),
    /// A changed movement report is held for the game to rule on ([`Hub::resolve_move`]).
    PlayerMove(u32),
    /// A player's packet is held for the game to rule on ([`Hub::rule_packet`]).
    PacketHeard(u32),
    /// A validated movement packet, whether or not it changes anything (`player_move_packet`).
    PlayerMovePacket {
        conn: u32,
        to: [f64; 3],
        to_rotation: [f32; 2],
        on_ground: bool,
        has_position: bool,
        has_rotation: bool,
    },
    /// An accepted position started a jump, before later gameplay packets.
    Jump {
        conn: u32,
        from: [f64; 3],
        yaw: f32,
    },
    /// A guest's client finished loading the level around them.
    PlayerLoaded(u32),
    /// A guest changed recipe book settings.
    RecipeBookSettings {
        conn: u32,
        book: i32,
        open: bool,
        filtering: bool,
    },
    /// A guest changed sneaking in a player input packet, already applied.
    Sneak {
        conn: u32,
        sneaking: bool,
    },
    /// A loaded guest sent their current player input flags.
    Input {
        conn: u32,
        flags: i32,
    },
    /// A loaded guest's client answered a ping (`ServerboundPongPacket`) numbered `id`.
    Pong {
        conn: u32,
        id: i32,
    },
    /// A guest was kicked, with the reason rendered by the hub.
    Kicked {
        conn: u32,
        player: u128,
        name: String,
        reason: String,
    },
    /// A guest's client started (`flying`) or stopped flying (their abilities packet), applied to
    /// the guest already: the game tells the mods, which may refuse it.
    Flight {
        conn: u32,
        flying: bool,
    },
    /// A chat line to show on the host (already broadcast to the guests);
    /// a dedicated server logs it, `[Not Secure]` unless signed and fresh.
    Chat {
        line: String,
        secure: bool,
    },
    /// A chat message a player sent (after it was broadcast), for server mods.
    PlayerChat {
        sender: u128,
        text: String,
    },
    /// A chat message the sender's chain let through,
    /// not yet broadcast: with server mods loaded, the game tells them
    /// (`native_server_chat`, NeoForge's `ServerChatEvent`) and then
    /// broadcasts it with `Hub::broadcast_chat`.
    ChatSubmitted {
        message: Box<chat::ChatMessage>,
        bound: Box<play::ChatTypeBound>,
        name: String,
    },
    /// A new chat session's announcement (`PlayerInfoUpdate` with
    /// INITIALIZE_CHAT) held behind a `ChatSubmitted` of the same tick: the
    /// game broadcasts it once it has relayed that message.
    ChatSessionStarted(Box<play::PlayerInfoUpdate>),
    /// A server log warning (ServerGamePacketListenerImpl's LOGGER.warn).
    Warn(String),
    /// A server log error (LOGGER.error).
    Error(String),
}

impl HostEvent {
    /// Whether this is what the game still has to do for guest `g` alone, so that it goes with them to the game
    /// they are handed to. A held packet or move ([`Self::PacketHeard`], [`Self::PlayerMove`]) is the hub's to
    /// rule on; a join, a leave and a kick belong to the game that tells them. What only tells the mods of a move
    /// ([`Self::PlayerMovePacket`]) is dropped, as at every level change.
    pub fn follows(&self, g: &Guest) -> bool {
        match self {
            Self::Packet(conn, _)
            | Self::TickEnd(conn, _)
            | Self::ClientInformation(conn, ..)
            | Self::Jump { conn, .. }
            | Self::PlayerLoaded(conn)
            | Self::RecipeBookSettings { conn, .. }
            | Self::Sneak { conn, .. }
            | Self::Input { conn, .. }
            | Self::Pong { conn, .. }
            | Self::Flight { conn, .. } => *conn == g.conn,
            Self::ChatSubmitted { message, .. } => message.sender == g.uuid,
            // Behind the message it was queued for (`Hub::announce_chat_session`).
            Self::ChatSessionStarted(update) => {
                update.entries.iter().any(|entry| entry.uuid == g.uuid)
            }
            _ => false,
        }
    }
}

/// The criteria `CriteriaTriggers.TICK` granted one player.
pub struct TickGrants {
    pub player: u128,
    pub entity_id: i32,
    pub name: String,
    pub conn: u32,
    pub now_millis: i64,
    pub first_tick: bool,
    pub sync: Arc<SyncData>,
    pub grants: Vec<super::advancements::CriterionGrant>,
}

/// What one player started and stopped tracking, in order, for the game to tell the mods.
pub struct TrackingBatch {
    pub player: u128,
    pub name: String,
    pub events: Vec<super::entity::TrackEvent>,
}

/// A holder whose synced attachments one player is sent whole, because the
/// player started seeing it.
pub struct AttachmentSnapshot {
    pub player: u128,
    pub holder: Holder,
}

/// Queues `holders` as snapshots for `player`.
fn queue_snapshots(
    snapshots: &mut Vec<AttachmentSnapshot>,
    player: u128,
    holders: impl IntoIterator<Item = Holder>,
) {
    snapshots.extend(
        holders
            .into_iter()
            .map(|holder| AttachmentSnapshot { player, holder }),
    );
}

/// Moves a guest's tracking events into `out`, one batch, and the entities it
/// started tracking into `snapshots`.
fn take_tracking(
    g: &mut Guest,
    out: &mut Vec<TrackingBatch>,
    snapshots: &mut Vec<AttachmentSnapshot>,
    sync_attachments: bool,
) {
    let events = g.tracker.take_events();
    if !events.is_empty() {
        if sync_attachments {
            let started = events.iter().filter(|e| e.start);
            queue_snapshots(
                snapshots,
                g.uuid,
                started.map(|e| Holder::Entity(e.entity as u32)),
            );
        }
        out.push(TrackingBatch {
            player: g.uuid,
            name: g.name.clone(),
            events,
        });
    }
}

pub struct Hub {
    packet_drain: Option<PacketDrain>,
    /// Payloads of connections still in configuration, refused by a busy guest. A player's wait
    /// at the head of their own inbox instead.
    deferred_payloads: Vec<crate::raw_payloads::Delivery>,
    /// Main-thread world identity used to bind typed network-context player handles.
    pub payload_player_epoch: Option<mod_api::WorldEpoch>,
    /// Clicks on and closings of native mods' menus, for the game.
    pub native_menu_events: Vec<super::menu::NativeMenuEvent>,
    /// The chunks players started and stopped watching, for the mods
    /// (`chunk_watch`): recorded only while a mod listens.
    pub chunk_watches: ChunkWatchLog,
    /// Kicks waiting for the game thread to notify native mods.
    pending_kicks: Vec<HostEvent>,
    pending_logouts: crate::fast_hash::FxHashMap<u128, Weak<()>>,
    /// The disk copy can be stale until this player's next successful logout save.
    failed_logout_saves: crate::fast_hash::FxHashSet<u128>,
    /// A native mod listens to `player_move`: a changed report waits for the game ([`pending_move`]).
    pub moves_listened: bool,
    /// A native mod listens to `serverbound_packet`, or to every packet of
    /// `serverbound_packet_body`: each packet waits for the game ([`heard_packet`]).
    pub packets_listened: bool,
    /// Protocol ids of play packets selected by a filtered native `serverbound_packet_body`
    /// listener: held for the mods when `packets_listened` is false.
    pub body_packet_ids: Vec<i32>,
    /// The packet the game is ruling on, and the guest whose next packet it passed.
    heard: Option<HeardPacket>,
    heard_pass: Option<u32>,
    /// A native mod listens to `player_move_packet`: every validated movement packet is told to
    /// the game.
    pub move_packets_listened: bool,
    /// `[transfer]` on (a dedicated server's `--transfers`): the players a proxy
    /// said would arrive (`player-expect`). None while it is off.
    pub transfers: Option<super::arrivals::Transfers>,
    /// The entities players started and stopped tracking, collected by
    /// `collect_tracking`, for the game to tell the mods.
    pub native_tracking: Vec<TrackingBatch>,
    /// The holders players started seeing, for the game to send their synced
    /// attachments (`flush_attachment_sync`).
    pub attachment_snapshots: Vec<AttachmentSnapshot>,
    /// Whether native mods can produce synced attachments.
    pub sync_attachments: bool,
    /// Criteria `CriteriaTriggers.TICK` granted to players, for the game to tell the mods.
    pub native_advancement_grants: Vec<TickGrants>,
    pub native_reload_pending: bool,
    /// Whether any native mod is loaded: `Input` and `Sneak` events only exist for them, so
    /// the hub queues none otherwise. The game sets it before each poll.
    pub mods_loaded: bool,
    /// Whether a mod listens for `player_pong`: only then is a pong answering a ping queued. The
    /// game sets it before each poll.
    pub pong_listened: bool,
    /// Players a native mod hid (`native_hide_player`), by UUID, on or off:
    /// only players of at least that permission level see them, in the
    /// player list, the world and their joining and leaving.
    pub hidden: crate::fast_hash::FxHashMap<u128, u8>,
    /// Players `player_hide_node` hid, by UUID, and the node that lets a viewer see them. Kept in
    /// sync across hubs through `SharedNames::node_hidden`.
    pub node_hidden: std::collections::HashMap<u128, mod_api::PermissionNode>,
    /// Players `refresh_player` hid from everyone: the level a mod hid them
    /// at before (`hidden`), and the tick it began.
    refreshing: Vec<(u128, u64)>,
    /// The type every client is shown an entity as (`entity_set_disguise`), by the entity's UUID.
    disguises: crate::fast_hash::FxHashMap<u128, Arc<str>>,
    /// Every entity a mod has disguised, cleared since or not: the movement excuse can't tell
    /// what each client has of one. The regions' hubs share it.
    pub was_disguised: Arc<std::sync::RwLock<crate::fast_hash::FxHashSet<u128>>>,
    /// Entities whose disguise changed: their clients are sent them again.
    disguise_dirty: Vec<(u128, u64)>,
    pub lan: Lan,
    pub config: HubConfig,
    /// What the hooks fired inside a click or a name format are given; the
    /// game replaces it on each reload.
    pub loop_context: Arc<LoopContext>,
    pub encoder: ChunkEncoder,
    /// Per-hub resident terrain encoder cache and worker pool; definitions and per-player
    /// assignments live in `self.lan.shared.terrain` so every region hub shares them.
    pub(in crate::lan) terrain_resident: Option<Box<super::terrain_view::Resident>>,
    pub guests: super::guest_list::GuestList,
    pub(super) sync: Arc<SyncData>,
    /// The active world session rule definitions.
    pub rule_registry: Arc<crate::gamerules::RuleRegistry>,
    pub ticks: u64,
    /// The tick the players' views were last compared (`update_retention`).
    views_checked: u64,
    /// `Level.soundSeedGenerator`: a fresh `nextLong` per `playSound`.
    pub(super) sound_seeds: Mutex<LegacyRandom>,
    pub(super) sound_order: Mutex<super::sound_order::SoundOrder>,
    /// The `player_movement_check` and `elytra_movement_check` game rules,
    /// set by the game before each tick.
    pub movement_checks: (bool, bool),
    /// The boxes of the active level's entities that `canBeCollidedWith` a player on the
    /// server (boats, living shulkers, held-still happy ghasts), set by the game before each
    /// drain: a guest's move collides with them (`EntityGetter.getEntityCollisions`).
    pub entity_colliders: Vec<horizon_core::geometry::Aabb>,
    /// Where those entities have been lately, for the copies the clients have of them.
    pub solids: super::solids::Solids,
    /// Where the shulker boxes' lids have been lately.
    pub lids: super::lids::Lids,
    /// Where geysers have been blowing lately.
    pub geysers: super::geysers::Geysers,
    /// The anticheat, when `server.toml` turns it on (dedicated servers).
    pub anticheat: Option<Box<super::anticheat::Anticheat>>,
    /// The item ledger's host, one for the whole server: the server's hub and every resident
    /// region's hold the same `Arc` ([`Hub::copy_region_settings`]), so a region's clicks and
    /// turns are booked in the server's ledger and its mints come from the server's counter,
    /// never an independent per-region one. Locked only for a booking, never across a tick.
    pub(super) provenance: Option<Arc<Mutex<super::provenance::ProvenanceHost>>>,
    /// The watchdog's mark of the region this hub is of; None for the server's.
    pub abandoned: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The word list behind `text_allowed`, `server.toml`'s `[chat_filter]` (dedicated servers):
    /// nothing else asks it; chat is the chat-guard mod's. One for the whole server: the server's hub
    /// and every resident region's hold the same one ([`SharedChatGuard`]).
    pub chat_filter: Option<SharedChatGuard>,
    /// The far ring, when `server.toml`'s `max_view_distance` turns it on (dedicated servers).
    pub far: Option<super::far::Far>,
    /// The `immediate_respawn` game rule, as the players were last told.
    immediate_respawn: bool,
    /// The `reduced_debug_info` game rule, as the players were last told.
    reduced_debug_info: bool,
    /// The `limited_crafting` game rule, as the players were last told.
    pub limited_crafting: bool,
    /// An integrated server's owner (`MinecraftServer.isSingleplayerOwner`),
    /// whose moves are never checked.
    pub singleplayer_owner: Option<u128>,
    /// Splitscreen seats an integrated server gave the owner's permissions
    /// (`IntegratedServer.joinSplit`): they are in `ops` for permission checks
    /// but are no `ops.json` entries, so `PlayerList.isOp` does not name them.
    pub split_players: std::collections::HashSet<u128>,
    /// The world is superflat (`ServerLevel.isFlat`, a world-wide flag, sent as
    /// `CommonPlayerSpawnInfo.isFlat` in every dimension).
    pub flat_world: bool,
    /// The world is the Debug preset (`CommonPlayerSpawnInfo.isDebug`).
    pub debug_world: bool,
    /// Who rides what, set by the game before each tick.
    pub riding: super::entity::Riding,
    /// The scoreboard's teams, set by the game each tick, for players' display names.
    pub teams: Vec<crate::scoreboard::Team>,
    /// Names a server mod shows for players in chat and the Tab list
    /// (`native_set_nickname`), by UUID. Their real name stays everywhere
    /// else: the log, commands, the hover of the shown name.
    pub nicknames: std::collections::HashMap<u128, String>,
    /// Names a server mod shows for players in the Tab list only (`player_set_list_name`),
    /// by UUID, over their nickname.
    pub list_names: std::collections::HashMap<u128, crate::text::Text>,
    /// Client-only entities a mod put in one viewer's client (`viewer_entity_spawn`), by
    /// (viewer UUID, entity id).
    pub viewer_entities: std::collections::HashSet<(u128, u32)>,
    /// The name the server's user cache knew a joining player by, by UUID, looked up before the
    /// cache learns the new one (PlayerList.placeNewPlayer's `oldName`); taken by the join line.
    pub former_names: std::collections::HashMap<u128, String>,
    last_clock: i64,
    last_rate: f32,
    /// The total and rate last told of the clock the level in place follows when it is not the
    /// Overworld's (`level_clock`); `i64::MIN` while none is.
    last_level_clock: (i64, f32),
    /// The Overworld clock's total while `World.day_time` follows another clock (the level in
    /// place has its own); None while it follows the Overworld's.
    pub overworld_day: Option<i64>,
    /// The clock `World.day_time` follows when it is not the Overworld's, with its rate
    /// and partial tick (`ServerClockInstance.packNetworkState`).
    pub level_clock: Option<(String, f32, f32)>,
    /// The Overworld clock instance's partial tick, as told to guests.
    pub overworld_partial: f32,
    /// The End clock instance's partial tick, told for the other clocks.
    pub end_partial: f32,
    /// Every world clock's `(total_ticks, partial_tick, effective_rate)` by registry
    /// name, filled by `sync_hub_clocks` for full-sync `SetTime` packets.
    pub clocks: std::collections::BTreeMap<String, (i64, f32, f32)>,
    /// Bumped by every `/time` command mutation (`ServerClockManager.modifyClock`):
    /// the next publication for an audience tells that audience the full clock
    /// state at once, even when the change is inside `sync_world`'s jump threshold
    /// (a partial reset on a paused clock). Each level keeps the revision it last
    /// published (`clock_revision_told`, swapped by `set_dimension`) and each
    /// viewed level keeps its own in its `Clock`, so a mutation is retained until
    /// every level's pass has published it, later dimension passes included.
    pub clock_revision: u64,
    /// The `clock_revision` last published to the level in place's players.
    clock_revision_told: u64,
    ticking: (f32, bool),
    /// The `tick_steps` count last broadcast.
    stepping: u32,
    weather: (bool, f32, f32),
    /// The clock and weather last sent in the levels not in place, by
    /// dimension (`set_dimension` swaps them with the fields above).
    level_sync: std::collections::HashMap<String, LevelSync>,
    /// Operators and their permission levels (dedicated servers).
    pub ops: std::collections::HashMap<u128, u8>,
    /// `entity-broadcast-range-percentage` (dedicated servers).
    pub entity_range_percent: i32,
    /// The chunk alias of the level in place, which the game sets each tick: entity tracking
    /// measures range to the alias of an entity nearest each player (`Entities::alias`).
    pub level_alias: horizon_core::chunk_alias::LevelAlias,
    /// `spawn-protection` (dedicated servers): the radius around the world
    /// spawn that only operators may change.
    pub spawn_protection: i32,
    /// `chat-spam-threshold-seconds` as a TickThrottler threshold (20 a second):
    /// over it, a guest who is not an operator is kicked. 0 never kicks.
    pub chat_spam_threshold: i32,
    /// `command-spam-threshold-seconds`, as `chat_spam_threshold`.
    pub command_spam_threshold: i32,
    /// `server.toml`'s `admin_feedback_to_ops` (dedicated servers): whether
    /// the other operators get a command's `[name: ...]` line (vanilla's
    /// broadcastToAdmins). False keeps it to the console's log.
    pub admin_feedback_to_ops: bool,
    chat_type: i32,
    dimension_type: i32,
    clock_ids: Vec<i32>,
    item_ids: std::collections::HashMap<Arc<str>, i32>,
    entity_types: std::collections::HashMap<String, i32>,
    /// The players whose region keeps them on its thread between ticks: their packets and leaves wait in
    /// `away_inbox` for it (a resident region, `regions.rs`).
    pub away: std::collections::HashSet<u32>,
    /// Players who logged in again from another place while a region holds them: the server's game asks their
    /// region to kick them (`Game::kick_away_duplicates`).
    pub away_duplicates: Vec<u128>,
    /// The events of away players, by connection, shared by the server's hub and every region's
    /// ([`AwayInbox`]).
    pub(crate) away_inbox: Arc<AwayInbox>,
    /// This is a region's hub (`region_shell`): the chat lines its players said are kept in `region_chat_out`.
    pub region_shell: bool,
    /// This hub's number among the server's (`Shared::hub_number`), and the revision of the shared names it has
    /// taken in (`sync_shared_names`).
    hub_number: u64,
    names_seen: u64,
    /// Whether `sync_shared_names` pulled a `node_hidden` change whose local viewer `sees_hidden`
    /// sets still need `Game::refresh_node_sight`.
    node_sight_dirty: bool,
    /// Chat lines said by players of this hub that players away in resident regions have to be sent too: the
    /// server's thread carries them there ([`RegionChat`]). Only filled while regions are resident.
    pub region_chat_out: Vec<chat::RegionChat>,
    /// The sleep counts (players not in spectator mode, in bed, asleep 100 ticks) the resident regions reported
    /// last, summed per dimension: the server's night skip counts them with its own players in that dimension.
    /// In a region's hub: its own report under its dimension.
    pub away_sleep: std::collections::HashMap<String, (i64, i64, i64)>,
    /// Dimensions whose night was skipped: each resident region in that dimension wakes its players on its next tick.
    pub wake_request: std::collections::HashSet<String>,
    /// Highest night-skip wake epoch this region hub has received from the server thread.
    pub wake_epoch: u64,
    /// Network events a landing gave back: the next poll handles them first.
    replay: Vec<(NetEvent, crate::net::ingress::ReceiveLease<NetEvent>)>,
    /// Each level's tracked entities, by dimension.
    entities: std::collections::HashMap<String, Entities>,
    /// Each level's entities that joined it after its tracking pass, as they
    /// were then, and the server tick they were noted in (`note_joined`).
    joined: std::collections::HashMap<String, (u64, Vec<EntityState>)>,
    /// Each level's fresh entities that joined it during the tick before its
    /// tracking pass (arrows shot by players or dispensers): paired as they
    /// joined (IN_GROUND false), then updated in the next pass.
    fresh_joined: std::collections::HashMap<String, Vec<EntityState>>,
    /// Each level's falling blocks and primed TNT that joined this tick,
    /// as they were after their first (late-pass) tick: the next tracking
    /// pass sends their first update from these states.
    deferred_first: std::collections::HashMap<String, std::collections::HashMap<i32, EntityState>>,
    /// The ranges of entity ids taken this tick in the phases vanilla runs
    /// before the level's ChunkMap.tick (`Entities::synced`).
    pub synced: Vec<(i32, i32)>,
    /// What one tick of entity tracking sends each guest, kept between ticks.
    entity_out: Vec<Vec<super::Body>>,
    /// Each placed guest's entities gone this tick, where they were last sent (only while the
    /// prediction records).
    entity_gone: Vec<Vec<[f64; 3]>>,
    /// Placed guest indices collected during `track_entities`, kept between ticks.
    entity_placed_scratch: Vec<usize>,
    /// Placed guests' `EntityState`s built during `track_entities`, kept between ticks.
    guest_entity_states_scratch: Vec<EntityState>,
    /// Server mods' commands, a root in the commands report's format, sent
    /// after vanilla's; the key the game last set them for.
    mod_commands: (serde_json::Value, Option<u64>),
    selector_tokens: Vec<horizon_client_core::registries::SelectorToken>,
    /// Players' areas in other levels and what their clients view of them (arismoko/horizon#3716).
    pub viewed: super::viewed_levels::ViewedLevels,
}

fn string(s: &str) -> Tag {
    Tag::String(JavaString::from(s))
}

/// A player's display name was formatted. Replace `displayname` to change it. Both sides.
#[inline(never)]
pub fn native_player_name_format(context: &LoopContext, username: &Text, displayname: &mut Text) {
    crate::native_client_hooks::player_name_format(context, username, displayname);
}

fn formatted_player_name(context: &LoopContext, name: &str, component: Tag) -> Tag {
    if !crate::native_client_hooks::has_mods() {
        return component;
    }
    let username = crate::text::Text::literal(name);
    let original = crate::scoreboard::tag_to_json(&component);
    let mut displayname = crate::scoreboard::comp_text(&original).with_component(original.clone());
    native_player_name_format(context, &username, &mut displayname);
    let result = displayname.component();
    if result == original {
        component
    } else {
        crate::scoreboard::component_tag(&result)
    }
}

/// Player.getDisplayName for a player in no team: the name, suggesting
/// `/tell NAME `, showing the player on hover and inserting the name.
pub fn display_name(context: &LoopContext, uuid: u128, name: &str) -> Tag {
    let words = [
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ];
    let component = Tag::compound([
        ("text", string(name)),
        (
            "click_event",
            Tag::compound([
                ("action", string("suggest_command")),
                ("command", string(&format!("/tell {name} "))),
            ]),
        ),
        (
            "hover_event",
            Tag::compound([
                ("action", string("show_entity")),
                ("id", string("minecraft:player")),
                ("uuid", Tag::IntArray(words.to_vec())),
                ("name", string(name)),
            ]),
        ),
        ("insertion", string(name)),
    ]);
    formatted_player_name(context, name, component)
}

/// ServerPlayer.getTabListDisplayName: the name the Tab list shows for
/// `player`, None to let the client choose it. Replace `display_name` to
/// change it.
#[inline(never)]
pub fn native_player_tab_list_name_format(
    context: &LoopContext,
    player: u128,
    name: &str,
    display_name: &mut Option<Text>,
) {
    crate::native_client_hooks::player_tab_list_name_format(context, player, name, display_name);
}

/// `LivingEntity.DATA_ARROW_COUNT_ID` (12) and `DATA_STINGER_COUNT_ID` (13):
/// the counts of what is stuck in a player or a mob, 0 by default. `meta`
/// gets the counts that are set and `defaults` both, so one back at zero is
/// sent as the default.
pub fn stuck_meta(
    meta: &mut Vec<(u8, i32, Value)>,
    defaults: &mut Vec<(u8, i32, Value)>,
    (arrows, stingers): (i32, i32),
) {
    for (index, count) in [(12, arrows), (13, stingers)] {
        if count != 0 {
            meta.push((index, serializer::INT, Value::Int(count)));
        }
        defaults.push((index, serializer::INT, Value::Int(0)));
    }
}

fn frozen_meta(state: &mut EntityState, ticks: i32) {
    if ticks != 0 {
        state.meta.push((7, serializer::INT, Value::Int(ticks)));
    }
    state.defaults.push((7, serializer::INT, Value::Int(0)));
}

/// The most entity data entries a player's tracked state holds besides its effects'
/// (`player_state`'s 7, then the stuck arrows and stingers, frozen ticks and the two shoulders),
/// and the most defaults (`player_state`'s 4, then those of the same).
const PLAYER_META_ENTRIES: usize = 12;
const PLAYER_META_DEFAULTS: usize = 9;

/// `Player.DATA_SHOULDER_PARROT_LEFT` (19) and `_RIGHT` (20), an
/// `OptionalInt`: 0 for none, else the parrot variant's id plus one.
fn shoulder_meta(state: &mut EntityState, shoulders: [Option<i32>; 2]) {
    for (index, variant) in [(19, shoulders[0]), (20, shoulders[1])] {
        if let Some(v) = variant {
            state.meta.push((
                index,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id(encode_optional_unsigned_int(Some(v))),
            ));
        }
        state
            .defaults
            .push((index, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)));
    }
}

/// The shoulder parrot slots that differ from what the player's client was
/// last sent, as entity data: 0 for none, else the variant's id plus one.
fn shoulder_changes(now: [Option<i32>; 2], sent: [Option<i32>; 2]) -> Vec<(u8, i32, Value)> {
    (19..)
        .zip(now.into_iter().zip(sent))
        .filter(|(_, (now, sent))| now != sent)
        .map(|(index, (now, _))| {
            let id = encode_optional_unsigned_int(now);
            (index, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(id))
        })
        .collect()
}

impl Hub {
    /// Player.getDisplayName: the name formatted for the player's team
    /// (PlayerTeam.formatNameForTeam), suggesting `/tell NAME `, showing the
    /// player on hover and inserting the name.
    /// A nickname (`nicknames`) takes the name's place in the text; the
    /// hover, the suggested `/tell` and the insertion keep the real name.
    pub fn player_display_name(&self, uuid: u128, name: &str) -> Tag {
        let shown = self.nicknames.get(&uuid).map_or(name, String::as_str);
        let team = self.teams.iter().find(|t| t.players.contains(name));
        if team.is_none() && shown == name {
            return display_name(&self.loop_context, uuid, name);
        }
        let mut c = match team {
            Some(team) => team.formatted_name_comp(&crate::scoreboard::literal(shown)),
            None => serde_json::json!({ "text": shown }),
        };
        c["click_event"] =
            serde_json::json!({"action": "suggest_command", "command": format!("/tell {name} ")});
        c["hover_event"] = serde_json::json!({"action": "show_entity", "id": "minecraft:player",
            "uuid": horizon_protocol::crypto::uuid_string(uuid), "name": name});
        c["insertion"] = name.into();
        formatted_player_name(
            &self.loop_context,
            name,
            crate::scoreboard::component_tag(&c),
        )
    }
}

impl Hub {
    /// PlayerList.placeNewPlayer's join line: `multiplayer.player.joined`, or
    /// `multiplayer.player.joined.renamed` with the cached old name when the
    /// player's name changed (ignoring case) since the user cache last saw it.
    fn joined_line(&mut self, uuid: u128, name: &str) -> Tag {
        let display = self.player_display_name(uuid, name);
        match self
            .former_names
            .remove(&uuid)
            .filter(|old| !old.eq_ignore_ascii_case(name))
        {
            Some(old) => yellow_names(
                "multiplayer.player.joined.renamed",
                vec![display, string(&old)],
            ),
            None => yellow_names("multiplayer.player.joined", vec![display]),
        }
    }
}

/// An entity type's registry id, remembered once looked up.
fn entity_type(
    types: &mut std::collections::HashMap<String, i32>,
    sync: &SyncData,
    kind: &str,
) -> Option<i32> {
    if let Some(id) = types.get(kind) {
        return Some(*id);
    }
    let id = sync.builtin.get("minecraft:entity_type")?.id(kind)?;
    types.insert(kind.to_owned(), id);
    Some(id)
}

/// ChunkTrackingView.contains: the chunks a player at (cx, cz) with view
/// distance `r` is sent (isWithinDistance with the neighbours' buffer).
pub(super) fn tracked(cx: i32, cz: i32, r: i32, x: i32, z: i32) -> bool {
    let dx = i64::from(((x - cx).abs() - 2).max(0));
    let dz = i64::from(((z - cz).abs() - 2).max(0));
    dx * dx + dz * dz < i64::from(r) * i64::from(r)
}

/// The view's queue around a new centre: the queued chunks still tracked, then
/// the tracked ones neither sent nor queued, closest first (a stable sort, so
/// equally close chunks keep their order).
fn requeue(
    queue: &mut Vec<(i32, i32)>,
    sent: &crate::fast_hash::FxHashSet<(i32, i32)>,
    center: (i32, i32),
    r: i32,
) {
    requeue_ring(queue, sent, center, 0, r);
}

/// `requeue` for the chunks tracked at `r` and not at `inner` (0: none): the far ring's.
fn requeue_ring(
    queue: &mut Vec<(i32, i32)>,
    sent: &crate::fast_hash::FxHashSet<(i32, i32)>,
    (cx, cz): (i32, i32),
    inner: i32,
    r: i32,
) {
    let tracked = |x, z| tracked(cx, cz, r, x, z) && !tracked(cx, cz, inner, x, z);
    queue.retain(|&(x, z)| tracked(x, z));
    // A walking player changes chunk every few ticks with hundreds of chunks
    // queued: a set, not a scan of the queue for each of the view's chunks.
    let mut queued: crate::fast_hash::FxHashSet<(i32, i32)> = queue.iter().copied().collect();
    for dz in -r - 2..=r + 2 {
        for dx in -r - 2..=r + 2 {
            let key = (cx + dx, cz + dz);
            if tracked(key.0, key.1) && !sent.contains(&key) && queued.insert(key) {
                queue.push(key);
            }
        }
    }
    queue.sort_by_key(|&(x, z)| i64::from(x - cx).pow(2) + i64::from(z - cz).pow(2));
}

/// Remove sorted, distinct batch indices, moving each surviving run at most once.
fn remove_batch(queue: &mut Vec<(i32, i32)>, indices: &[usize]) {
    let Some((&first, rest)) = indices.split_first() else {
        return;
    };
    let mut write = first;
    let mut read = first + 1;
    for &index in rest {
        if read < index {
            queue.copy_within(read..index, write);
            write += index - read;
        }
        read = index + 1;
    }
    queue.copy_within(read.., write);
    queue.truncate(queue.len() - indices.len());
}

/// A player's next chunks (`Hub::next_batch`), with their places in its queues: the view's, then
/// the far ring's. Missing saved columns stay queued for a later retry.
struct Batch<'w> {
    near: Vec<(usize, &'w Chunk)>,
    far: Vec<(usize, Column<'w>)>,
}

/// A far chunk to send: the level's own while it holds it, else what the save's readers made.
enum Column<'w> {
    Level(&'w Chunk),
    Saved(Arc<[u8]>),
}

/// A body in a batch: a column of `Columns`, a reference to one the client holds, by its hash, or
/// one read from the save.
enum Body {
    Level(usize),
    Reference((i32, i32), u64, Vec<u8>),
    Saved(Arc<[u8]>),
}

/// The level's columns a tick's batches send, each once, with the number of batches taking it.
#[derive(Default)]
struct Columns<'w> {
    chunks: Vec<&'w Chunk>,
    uses: Vec<usize>,
    index: crate::fast_hash::FxHashMap<(i32, i32), usize>,
}

impl<'w> Columns<'w> {
    fn add(&mut self, chunk: &'w Chunk) -> usize {
        let j = *self.index.entry((chunk.x, chunk.z)).or_insert_with(|| {
            self.chunks.push(chunk);
            self.uses.push(0);
            self.chunks.len() - 1
        });
        self.uses[j] += 1;
        j
    }
}

/// What a level's players were last told of its clock and weather.
#[derive(Clone, Copy)]
struct LevelSync {
    last_clock: i64,
    last_rate: f32,
    last_level_clock: (i64, f32),
    clock_revision_told: u64,
    weather: (bool, f32, f32),
}

impl Default for LevelSync {
    fn default() -> Self {
        Self {
            last_clock: i64::MIN,
            last_rate: 0.0,
            last_level_clock: (i64::MIN, 0.0),
            clock_revision_told: 0,
            weather: (false, 0.0, 0.0),
        }
    }
}

type HeldEvent = (NetEvent, crate::net::ingress::ReceiveLease<NetEvent>);

/// The connection an event belongs to, if any (a duplicate login and a join belong to none).
fn event_conn(event: &NetEvent) -> Option<u32> {
    match event {
        NetEvent::Packet(conn, ..) | NetEvent::Left(conn, _) | NetEvent::Kicked { conn, .. } => {
            Some(*conn)
        }
        NetEvent::RawPayload(delivery) => delivery.conn,
        NetEvent::Duplicate(_) | NetEvent::Joined(_) => None,
    }
}

/// The network events of players away in resident regions, one queue per connection. The server's hub reads the
/// network and puts each away player's events in their queue; the hub that holds the player (a region's, on its
/// own thread and its own schedule) takes them at its tick. A queue is the connection's, not a region's, so a
/// player handed from one region to another keeps their events in order, whoever holds them in between.
#[derive(Default)]
pub struct AwayInbox {
    conns: Mutex<crate::fast_hash::FxHashMap<u32, std::collections::VecDeque<HeldEvent>>>,
}

impl AwayInbox {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<
        '_,
        crate::fast_hash::FxHashMap<u32, std::collections::VecDeque<HeldEvent>>,
    > {
        self.conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn push(&self, conn: u32, event: HeldEvent) {
        self.lock().entry(conn).or_default().push_back(event);
    }
    /// The events of `conns` from the front of each queue while `handles` takes them: the first it does not take
    /// stops its connection's, which waits with every later event for the server's thread.
    fn take_for(&self, conns: &[u32], handles: impl Fn(&NetEvent) -> bool) -> Vec<HeldEvent> {
        let mut out = Vec::new();
        let mut inbox = self.lock();
        for conn in conns {
            let Some(queue) = inbox.get_mut(conn) else {
                continue;
            };
            // An emptied queue stays: the connection's next event reuses its buffer instead of growing a new one
            // every tick. `take_all` (the player leaving the regions) removes it, and so does the end of the
            // connection here: nothing more comes for it.
            let mut ended = false;
            while queue.front().is_some_and(|(e, _)| handles(e)) {
                if let Some(held) = queue.pop_front() {
                    ended |= matches!(held.0, NetEvent::Left(..) | NetEvent::Kicked { .. });
                    out.push(held);
                }
            }
            if ended && queue.is_empty() {
                inbox.remove(conn);
            }
        }
        out
    }
    /// Every event of `conns`, in order.
    fn take_all(&self, conns: &[u32]) -> Vec<HeldEvent> {
        let mut inbox = self.lock();
        conns
            .iter()
            .filter_map(|c| inbox.remove(c))
            .flatten()
            .collect()
    }
    /// How many events wait for connection `conn`.
    pub fn held(&self, conn: u32) -> usize {
        self.lock()
            .get(&conn)
            .map_or(0, std::collections::VecDeque::len)
    }
    /// What `f` makes of the events waiting for connection `conn`, in order.
    #[cfg(test)]
    pub(crate) fn peek<R>(&self, conn: u32, f: impl FnOnce(&[&NetEvent]) -> R) -> R {
        let inbox = self.lock();
        let events: Vec<&NetEvent> = inbox
            .get(&conn)
            .map(|q| q.iter().map(|(e, _)| e).collect())
            .unwrap_or_default();
        f(&events)
    }
}

impl Hub {
    /// A hub for one region's players on a region thread, made once per region game and given the players for each
    /// tick ([`Hub::lend_guests`]). It shares this hub's connections and registries; the server's hub still reads
    /// the network and sends the chunks and entities.
    pub fn region_shell(&self) -> Hub {
        let mut hub = Hub::new(
            self.lan.detached(),
            self.sync.clone(),
            self.encoder.detached(),
            self.config.clone(),
            self.loop_context.clone(),
        );
        hub.copy_region_settings(self);
        hub.region_shell = true;
        hub.away_inbox = Arc::clone(&self.away_inbox);
        hub
    }

    /// Bind a newly lent shell before it encodes any chunks. A level can reopen with the
    /// same name but a different type and height while this shell is in the spare pool.
    pub fn bind_region_dimension(&mut self, from: &Hub) {
        self.config.levels.clone_from(&from.config.levels);
        if self.config.dimension == from.config.dimension {
            self.refresh_dimension_shape();
        } else {
            self.set_dimension(&from.config.dimension);
        }
    }

    /// What a region's hub reads of the server's each tick: the rules and settings the game set on it.
    pub fn copy_region_settings(&mut self, from: &Hub) {
        // The far ring (`max_view_distance`) reaches the players of every region: each region's hub sends
        // its own players' chunks, so it needs a ring of its own.
        match (&self.far, &from.far) {
            (None, Some(ring)) => self.far = Some(ring.sibling()),
            (Some(_), None) => self.far = None,
            (Some(own), Some(ring)) if own.max != ring.max => self.far = Some(ring.sibling()),
            _ => {}
        }
        from.region_update()(self);
        // A proxy's hand-overs: the server's settings and stop, and the same table of expected players, so a
        // region exports and releases the players it holds (`player-export`, `player-release`).
        match (&mut self.transfers, &from.transfers) {
            (_, None) => self.transfers = None,
            (Some(own), Some(t)) if Arc::ptr_eq(&own.expected, &t.expected) => {
                own.settings.clone_from(&t.settings);
                own.stopping = t.stopping;
            }
            (_, Some(t)) => {
                self.transfers = Some(super::arrivals::Transfers {
                    settings: t.settings.clone(),
                    expected: Arc::clone(&t.expected),
                    stopping: t.stopping,
                    stop_wait: None,
                });
            }
        }
        self.copy_region_anticheat(from.anticheat.as_deref());
    }

    /// The same update for a region still in its tick. A live far ring or proxy transfer
    /// stays on the direct path, where the server can see what the region already holds.
    pub fn queued_region_settings(&self) -> Option<impl FnOnce(&mut Self) + Send + use<>> {
        if self.far.is_some() || self.transfers.is_some() {
            return None;
        }
        let update = self.region_update();
        let anticheat = self.anticheat.as_ref().map(|a| Box::new(a.for_region()));
        Some(move |region: &mut Self| {
            region.far = None;
            region.transfers = None;
            update(region);
            region.copy_region_anticheat(anticheat.as_deref());
        })
    }

    /// Capture only the settings to apply, so they can travel in the region's inbox without
    /// lending its game to the server thread or building another hub.
    fn region_update(&self) -> impl FnOnce(&mut Self) + Send + use<> {
        let Self {
            ticks,
            movement_checks,
            immediate_respawn,
            reduced_debug_info,
            limited_crafting,
            singleplayer_owner,
            flat_world,
            debug_world,
            entity_range_percent,
            spawn_protection,
            admin_feedback_to_ops,
            weather,
            ticking,
            stepping,
            last_clock,
            last_rate,
            mods_loaded,
            ..
        } = *self;
        let teams = self.teams.clone();
        let ops = self.ops.clone();
        let mod_level = self.encoder.mod_level;
        let view = self.config.view_distance;
        let simulation = self.config.simulation_distance;
        let chat_filter = self.chat_filter.clone();
        let provenance = self.provenance.clone();
        let was_disguised = Arc::clone(&self.was_disguised);
        move |region| {
            region.ticks = region.ticks.max(ticks);
            region.movement_checks = movement_checks;
            region.immediate_respawn = immediate_respawn;
            region.reduced_debug_info = reduced_debug_info;
            region.limited_crafting = limited_crafting;
            region.singleplayer_owner = singleplayer_owner;
            region.flat_world = flat_world;
            region.debug_world = debug_world;
            region.teams = teams;
            // Nicknames, Tab list names and hides come through the shared names (`sync_shared_names`):
            // a copy here would leave that sync nothing to tell this hub's players.
            region.ops = ops;
            region.entity_range_percent = entity_range_percent;
            region.spawn_protection = spawn_protection;
            region.admin_feedback_to_ops = admin_feedback_to_ops;
            region.weather = weather;
            region.ticking = ticking;
            region.stepping = stepping;
            region.last_clock = last_clock;
            region.last_rate = last_rate;
            region.mods_loaded = mods_loaded;
            region.encoder.mod_level = mod_level;
            // A running server can change distances through the console, management protocol or a mod.
            if region.config.view_distance != view {
                region.set_view_distance(view);
            }
            if region.config.simulation_distance != simulation {
                region.set_simulation_distance(simulation);
            }
            region.tell_missed_distances();
            // Share the server's chat filter and item ledger. Terrain view assignments live in
            // `lan.shared.terrain`, and each hub keeps its own terrain encoder cache.
            region.chat_filter = chat_filter;
            region.provenance = provenance;
            region.was_disguised = was_disguised;
        }
    }

    fn copy_region_anticheat(&mut self, server: Option<&super::anticheat::Anticheat>) {
        // The region's players are checked on its thread, with the server's settings, flag log and kicks.
        if self.anticheat.is_some() != server.is_some() {
            self.anticheat = server.map(|a| Box::new(a.for_region()));
        } else if let (Some(own), Some(server)) = (self.anticheat.as_deref_mut(), server) {
            #[cfg(any(test, feature = "test-anticheat-clock"))]
            {
                own.test_now_ms = server.test_now_ms;
            }
            // A live change of settings/state reaches the players of every region.
            if own.config != server.config || !std::sync::Arc::ptr_eq(&own.cases, &server.cases) {
                *own = server.for_region();
            }
        }
    }

    /// Every region's guests split off at once (`region_of` a connection's region), each guest moved once.
    pub fn split_guests(
        &mut self,
        regions: usize,
        region_of: impl Fn(u32) -> Option<usize>,
    ) -> Vec<Vec<Guest>> {
        let mut out: Vec<Vec<Guest>> = (0..regions).map(|_| Vec::new()).collect();
        let mut kept = Vec::with_capacity(self.guests.len());
        for g in self.guests.take_rows() {
            // Virtual operators stay pinned to the server-thread hub so region splits never
            // move or duplicate them across hubs.
            match (!g.is_virtual_operator())
                .then(|| region_of(g.conn))
                .flatten()
            {
                Some(r) if r < regions => {
                    if g.placed && g.participates_online() && !self.lan.shared.roster_has(g.conn) {
                        self.publish_guest(&g);
                    }
                    self.lan
                        .shared
                        .roster_lend_scoreboard(g.conn, g.scoreboard.clone());
                    out[r].push(g)
                }
                _ => kept.push(g),
            }
        }
        self.guests.extend(kept);
        out
    }

    /// The guest on `conn` taken out for a region's hub, with the roster entry and scoreboard view the other hubs
    /// keep for them ([`Hub::split_guests`] does the same for every region at once).
    pub fn lend_guest(&mut self, conn: u32) -> Vec<Guest> {
        let out = self.hand_guests(&[conn]);
        for g in &out {
            if g.placed && g.participates_online() && !self.lan.shared.roster_has(g.conn) {
                self.publish_guest(g);
            }
            self.lan
                .shared
                .roster_lend_scoreboard(g.conn, g.scoreboard.clone());
        }
        out
    }

    /// The guest on `conn` handed out of this hub to another game's (a teleport, a join or a respawn into a
    /// region): the scoreboard their client has stays in the roster, where the server's game updates it.
    pub fn keep_scoreboard_away(&self, g: &Guest) {
        self.lan
            .shared
            .roster_keep_scoreboard(g.conn, &g.scoreboard);
    }

    /// The guests on `conns` taken out, to hand to another region's hub: a region splitting one off.
    ///
    /// A packet the mods were still to rule on goes with its player, ahead of the ones behind it.
    pub fn hand_guests(&mut self, conns: &[u32]) -> Vec<Guest> {
        for conn in conns {
            if let Some(held) = self.heard.take_if(|held| held.conn == *conn) {
                self.requeue_heard(held);
            }
        }
        let mut out = Vec::new();
        let mut kept = Vec::with_capacity(self.guests.len());
        for g in self.guests.take_rows() {
            if conns.contains(&g.conn) && !g.is_virtual_operator() {
                out.push(g);
            } else {
                kept.push(g);
            }
        }
        self.guests.extend(kept);
        out
    }

    /// A region's hub that is merged into this one: its guests and what its tick left. They were never home,
    /// so unlike [`Hub::take_guests_back`] nothing of the server's roster changes hands.
    pub fn take_peer_guests(&mut self, peer: &mut Hub) {
        self.ticks = self.ticks.max(peer.ticks);
        for guest in peer.guests.iter() {
            guest.trace_handoff("merge");
        }
        self.guests.extend(peer.guests.take_rows());
        self.native_menu_events.append(&mut peer.native_menu_events);
        self.native_tracking.append(&mut peer.native_tracking);
        self.attachment_snapshots
            .append(&mut peer.attachment_snapshots);
        self.native_advancement_grants
            .append(&mut peer.native_advancement_grants);
        for (k, v) in peer.item_ids.drain() {
            self.item_ids.entry(k).or_insert(v);
        }
        self.pending_kicks.append(&mut peer.pending_kicks);
        self.restore_guest_order();
    }

    /// The guests in connection order again after regions gave theirs back ([`Hub::take_guests_back`] only
    /// appends).
    pub fn restore_guest_order(&mut self) {
        self.guests.sort_by_connection();
    }

    /// A region hub's guests back, with what its tick left for this hub.
    pub fn take_guests_back(&mut self, region: &mut Hub) {
        self.ticks = self.ticks.max(region.ticks);
        // What the server sent their clients of the scoreboard meanwhile.
        let mut guests = region.guests.take_rows();
        for g in &mut guests {
            if let Some(view) = self.lan.shared.roster_return_scoreboard(g.conn) {
                g.scoreboard = view;
            }
        }
        self.guests.extend(guests);
        self.native_menu_events
            .append(&mut region.native_menu_events);
        self.native_tracking.append(&mut region.native_tracking);
        self.attachment_snapshots
            .append(&mut region.attachment_snapshots);
        self.native_advancement_grants
            .append(&mut region.native_advancement_grants);
        for (k, v) in region.item_ids.drain() {
            self.item_ids.entry(k).or_insert(v);
        }
        self.pending_kicks.append(&mut region.pending_kicks);
    }

    pub fn new(
        lan: Lan,
        sync: Arc<SyncData>,
        encoder: ChunkEncoder,
        config: HubConfig,
        loop_context: Arc<LoopContext>,
    ) -> Self {
        let chat_type = sync
            .id("minecraft:chat_type", "minecraft:chat")
            .unwrap_or(0);
        let dimension_type = sync
            .id(
                "minecraft:dimension_type",
                config.levels.dimension_type(&config.dimension),
            )
            .unwrap_or(0);
        let clock_ids = (0..sync.dynamic.len("minecraft:world_clock") as i32).collect();
        let mut encoder = encoder;
        encoder.set_dimension(config.levels.get(&config.dimension));
        let hub_number = lan.shared.hub_number();
        Self {
            payload_player_epoch: None,
            lan,
            config,
            loop_context,
            encoder,
            guests: Default::default(),
            sync,
            rule_registry: crate::gamerules::rule_registry(),
            ticks: 0,
            views_checked: u64::MAX,
            sound_seeds: Mutex::new(crate::random_source::create()),
            sound_order: Mutex::default(),
            immediate_respawn: false,
            reduced_debug_info: false,
            limited_crafting: false,
            movement_checks: (true, true),
            entity_colliders: Vec::new(),
            solids: Default::default(),
            lids: Default::default(),
            geysers: Default::default(),
            anticheat: None,
            provenance: None,
            abandoned: None,
            chat_filter: None,
            far: None,
            singleplayer_owner: None,
            split_players: Default::default(),
            flat_world: false,
            debug_world: false,
            riding: Default::default(),
            last_clock: i64::MIN,
            last_rate: 0.0,
            last_level_clock: (i64::MIN, 0.0),
            overworld_day: None,
            level_clock: None,
            overworld_partial: 0.0,
            end_partial: 0.0,
            clocks: Default::default(),
            clock_revision: 0,
            clock_revision_told: 0,
            ticking: (20.0, false),
            stepping: 0,
            ops: Default::default(),
            entity_range_percent: 100,
            level_alias: Default::default(),
            spawn_protection: 0,
            chat_spam_threshold: 0,
            command_spam_threshold: 0,
            admin_feedback_to_ops: true,
            weather: (false, 0.0, 0.0),
            level_sync: Default::default(),
            chat_type,
            dimension_type,
            clock_ids,
            item_ids: Default::default(),
            entity_types: Default::default(),
            away: Default::default(),
            away_sleep: std::collections::HashMap::new(),
            wake_request: std::collections::HashSet::new(),
            wake_epoch: 0,
            away_duplicates: Vec::new(),
            away_inbox: Arc::default(),
            region_shell: false,
            hub_number,
            names_seen: 0,
            node_sight_dirty: false,
            region_chat_out: Vec::new(),
            replay: Vec::new(),
            entities: Default::default(),
            joined: Default::default(),
            fresh_joined: Default::default(),
            deferred_first: Default::default(),
            synced: Vec::new(),
            entity_out: Vec::new(),
            entity_gone: Vec::new(),
            entity_placed_scratch: Vec::new(),
            guest_entity_states_scratch: Vec::new(),
            mod_commands: (serde_json::Value::Null, None),
            selector_tokens: Vec::new(),
            native_menu_events: Vec::new(),
            chunk_watches: ChunkWatchLog::default(),
            terrain_resident: None,
            packet_drain: None,
            deferred_payloads: Vec::new(),
            pending_kicks: Vec::new(),
            pending_logouts: Default::default(),
            failed_logout_saves: Default::default(),
            moves_listened: false,
            packets_listened: false,
            body_packet_ids: Vec::new(),
            heard: None,
            heard_pass: None,
            move_packets_listened: false,
            transfers: None,
            native_tracking: Vec::new(),
            attachment_snapshots: Vec::new(),
            sync_attachments: false,
            native_advancement_grants: Vec::new(),
            native_reload_pending: false,
            mods_loaded: false,
            pong_listened: false,
            hidden: Default::default(),
            node_hidden: std::collections::HashMap::new(),
            refreshing: Vec::new(),
            disguises: Default::default(),
            was_disguised: Default::default(),
            disguise_dirty: Vec::new(),
            teams: Vec::new(),
            nicknames: std::collections::HashMap::new(),
            list_names: std::collections::HashMap::new(),
            viewer_entities: std::collections::HashSet::new(),
            former_names: std::collections::HashMap::new(),
            viewed: Default::default(),
        }
    }

    pub fn guest(&self, conn: u32) -> Option<&Guest> {
        self.guests.get(self.guests.connection_index(conn)?)
    }
    pub fn update_guest<T>(
        &mut self,
        conn: u32,
        update: impl FnOnce(&mut Guest) -> T,
    ) -> Option<T> {
        self.guests.update_connection(conn, update)
    }

    /// The network id of a name in a built-in or synchronized registry.
    pub fn registry_id(&self, registry: &str, name: &str) -> Option<i32> {
        self.sync.id(registry, name)
    }

    /// The name of a network id in a built-in registry.
    pub fn registry_name(&self, registry: &str, id: i32) -> Option<&str> {
        self.sync.builtin.get(registry)?.name(id)
    }

    pub fn item_id(&mut self, item: &Arc<str>) -> i32 {
        if let Some(id) = self.item_ids.get(item) {
            return *id;
        }
        let id = self
            .sync
            .builtin
            .get("minecraft:item")
            .and_then(|i| i.id(item))
            .unwrap_or(0);
        self.item_ids.insert(item.clone(), id);
        id
    }
    pub fn stack(&mut self, s: &Option<ItemStack>) -> Option<horizon_protocol::item::Stack> {
        let item = s.as_ref()?.item.clone();
        let id = self.item_id(&item);
        let sync = self.sync.clone();
        // The stacks inside it (a bundle's contents, a crossbow's projectiles)
        // have ids of their own.
        let item_id = |name: &str| {
            if name == &*item {
                return id;
            }
            sync.builtin
                .get("minecraft:item")
                .and_then(|i| i.id(name))
                .unwrap_or(0)
        };
        let mut stack = stack_with_blocks(
            item_id,
            |registry, name| sync.id(registry, name),
            s,
            self.encoder.blocks.as_ref(),
        )?;
        // `ResolvableProfile` resolution: a head of a player who is on shows their skin.
        super::guest::resolve_profile(&mut stack, |id, name| {
            let g = match id {
                Some(id) => self.guests.uuid_index(id).map(|i| &self.guests[i]),
                None => name
                    .and_then(|n| self.guests.name_indexes(n).next())
                    .map(|i| &self.guests[i]),
            }?;
            // The mods' overrides replace the login's properties of the same name.
            let properties = g
                .properties
                .iter()
                .filter(|p| !g.profile_overrides.iter().any(|o| o.name == p.name))
                .chain(&g.profile_overrides)
                .map(|p| (p.name.clone(), p.value.clone(), p.signature.clone()))
                .collect();
            Some((g.name.clone(), g.uuid, properties))
        });
        Some(stack)
    }

    /// `PlayerList.broadcastAll`: send a packet to every placed player.
    pub fn broadcast(&self, packet: &C) {
        self.broadcast_to(packet, self.online_players());
    }
    /// [`Self::broadcast`] for a tab list change: the players of the other hubs (the server's, other resident
    /// regions') get it too, from the shared roster.
    pub fn broadcast_tab(&self, packet: &C) {
        // Even a latency identifies the player by UUID: only to clients that have the entry.
        if let C::PlayerInfoUpdate(update) = packet {
            return self.update_tab_entries(update, true);
        }
        self.broadcast(packet);
        self.send_to_roster_others(&packet.encode());
    }
    /// Sends already encoded packet bytes to the players of the other hubs.
    fn send_to_roster_others(&self, body: &[u8]) {
        for e in self.remote_roster() {
            e.sender.send(body.to_vec());
        }
    }
    /// The players in other hubs: the receivers of a line that this hub's players said, which `chat_recipient`
    /// is asked about as it is for this hub's own.
    pub fn roster_other_uuids(&self) -> Vec<u128> {
        self.remote_roster().into_iter().map(|e| e.uuid).collect()
    }
    /// Sends the scoreboard changes to the players in other hubs (resident regions).
    pub fn sync_scoreboard_others(&self, view: &super::scoreboard::View) {
        self.lan
            .shared
            .roster_sync_scoreboard(|c| self.guest(c).is_some(), view);
    }
    /// A player of another hub (a region holds them), by name (any case) or by UUID: their UUID and name.
    pub fn roster_other_player(
        &self,
        name: Option<&str>,
        uuid: Option<u128>,
    ) -> Option<(u128, String)> {
        self.remote_roster().into_iter().find_map(|e| {
            let called = e.info.name.as_deref().unwrap_or_default();
            let hit = name.is_some_and(|n| n.eq_ignore_ascii_case(called)) || uuid == Some(e.uuid);
            hit.then(|| (e.uuid, called.to_owned()))
        })
    }
    /// A player of another hub by name (any case) or UUID, with where they stood at the end of their hub's last
    /// tick: UUID, name and place. None when the player is in this hub, nowhere, or has no place yet.
    pub fn roster_other_place(
        &self,
        name: Option<&str>,
        uuid: Option<u128>,
    ) -> Option<(u128, String, super::RosterPlace)> {
        self.remote_roster().into_iter().find_map(|e| {
            let called = e.info.name.as_deref().unwrap_or_default();
            let hit = name.is_some_and(|n| n.eq_ignore_ascii_case(called)) || uuid == Some(e.uuid);
            hit.then(|| e.place.map(|p| (e.uuid, called.to_owned(), p)))
                .flatten()
        })
    }
    /// The players of the other hubs (a region holds them), as the shared roster has them.
    pub fn roster_others_list(&self) -> Vec<super::RosterEntry> {
        self.remote_roster()
    }
    fn remote_roster(&self) -> Vec<super::RosterEntry> {
        self.lan.shared.roster_others(|c| self.guest(c).is_some())
    }
    /// Whether players are in other hubs.
    pub fn has_roster_others(&self) -> bool {
        self.lan
            .shared
            .has_roster_others(|c| self.guest(c).is_some())
    }
    /// Puts this hub's placed players in the shared roster (or refreshes their entries).
    pub fn publish_roster(&self) {
        for g in self
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
        {
            self.publish_guest(g);
        }
    }
    pub(super) fn publish_guest(&self, g: &Guest) {
        self.lan.shared.roster_set(super::RosterEntry {
            conn: g.conn,
            uuid: g.uuid,
            name: g.name.clone(),
            entity_id: g.entity_id as u32,
            sender: g.sender.clone(),
            info: self.player_info(g.uuid, &g.name, g.game_mode, 0),
            latency: g.latency.clone(),
            permission: g.permission,
            debug_subscriptions: g.debug_subscriptions.clone(),
            chat_visibility: g.info.chat_visibility,
            scoreboard: None,
            place: Some(super::RosterPlace {
                dimension: g.dimension,
                position: g.position,
                eye_height: g.eye_height(),
                rotation: [g.yaw, g.pitch],
                health: g.health,
                game_mode: g.game_mode,
                won_game: g.won_game,
                seen_credits: g.seen_credits,
            }),
        });
    }
    fn broadcast_to<'g>(&self, packet: &C, guests: impl IntoIterator<Item = &'g Guest>) {
        let mut body = None;
        for g in guests {
            if let C::RemoveEntities(p) = packet {
                self.send_ordered_removal(g, &p.ids);
            } else {
                let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
                g.sender.send_many([body.clone()]);
            }
        }
    }
    /// MinecraftServer.onGameRuleChanged: every player is told when
    /// `immediate_respawn` changes; a joining player's Login carries it.
    pub fn set_immediate_respawn(&mut self, on: bool) {
        if self.immediate_respawn != on {
            self.immediate_respawn = on;
            self.broadcast(&C::GameEvent(play::GameEvent {
                event: game_event::IMMEDIATE_RESPAWN,
                param: if on { 1.0 } else { 0.0 },
            }));
        }
    }
    /// MinecraftServer.onGameRuleChanged: every player gets entity event 22
    /// (reduced) or 23 (full) for themselves when `reduced_debug_info`
    /// changes; a joining player's Login carries it.
    pub fn set_reduced_debug_info(&mut self, on: bool) {
        if self.reduced_debug_info != on {
            self.reduced_debug_info = on;
            for g in self.guests.iter().filter(|g| g.placed) {
                g.send(&C::EntityEvent(play::EntityEvent {
                    id: g.entity_id,
                    event: if on { 22 } else { 23 },
                }));
            }
        }
    }
    /// `MinecraftServer.onGameRuleChanged`: every player is told when
    /// `limited_crafting` changes; a joining player's Login carries it.
    pub fn set_limited_crafting(&mut self, on: bool) {
        if self.limited_crafting != on {
            self.limited_crafting = on;
            self.broadcast(&C::GameEvent(play::GameEvent {
                event: game_event::LIMITED_CRAFTING,
                param: if on { 1.0 } else { 0.0 },
            }));
        }
    }
    /// PlayerList.setViewDistance: every player is told the new radius,
    /// and each one's chunks follow it, up to what they asked for
    /// (ChunkMap.getPlayerViewDistance).
    pub fn set_view_distance(&mut self, distance: i32) {
        self.config.view_distance = distance;
        let distance = self.chunk_radius();
        self.broadcast(&C::SetChunkCacheRadius(play::Distance { distance }));
        self.guests.update_all(|g| {
            // Mth.clamp(requested, 2, serverViewDistance): Java's max then min order also
            // handles a management value below two without panicking when the bounds cross.
            g.view_distance = i32::from(g.info.view_distance)
                .max(2)
                .min(self.config.view_distance);
            g.center = None;
            if let Some(told) = &mut g.distances_told {
                (told.view, told.radius) = (self.config.view_distance, distance);
            }
        });
    }
    /// The distances in force here, as a player is told them.
    fn distances(&self) -> super::guest::Distances {
        super::guest::Distances {
            view: self.config.view_distance,
            radius: self.chunk_radius(),
            simulation: self.config.simulation_distance,
        }
    }
    /// Tells the players that were in another hub, or on their way between two, while the distances changed:
    /// neither hub's [`Self::set_view_distance`] reached them.
    fn tell_missed_distances(&mut self) {
        let now = self.distances();
        self.guests.update_where(
            |g| g.distances_told.is_some_and(|told| told != now),
            |g| {
                let Some(told) = g.distances_told.replace(now) else {
                    return;
                };
                if told.radius != now.radius {
                    let distance = now.radius;
                    g.send(&C::SetChunkCacheRadius(play::Distance { distance }));
                }
                if told.simulation != now.simulation {
                    let distance = now.simulation;
                    g.send(&C::SetSimulationDistance(play::Distance { distance }));
                }
                g.view_distance = i32::from(g.info.view_distance).max(2).min(now.view);
                g.center = None;
            },
        );
    }
    /// The radius the players are told (Login, SetChunkCacheRadius): with the far ring on, its
    /// `max_view_distance`, so that a client keeps and draws what it is sent past the view.
    fn chunk_radius(&self) -> i32 {
        let view = self.config.view_distance;
        self.far.as_ref().map_or(view, |far| far.max.max(view))
    }
    /// How far a player is sent chunks: its view, and with the far ring on, as far as it asked for
    /// up to `max_view_distance`.
    fn reach(&self, g: &Guest) -> i32 {
        self.far.as_ref().map_or(g.view_distance, |far| {
            i32::from(g.info.view_distance)
                .min(far.max)
                .max(g.view_distance)
        })
    }
    /// The areas of this level the players are sent: each placed (or held) player's view, and the
    /// areas of those looking at it from another level.
    fn level_areas(&self) -> Vec<super::chunk_cache::Area> {
        let dimension = &self.config.dimension;
        let mut areas = Vec::new();
        for (i, g) in self.guests.iter().enumerate() {
            if self.watches(g) {
                areas.push((i, g.center.unwrap_or_else(|| g.view_chunk()), self.reach(g)));
            } else if g.views_level(dimension)
                && let Some(view) = g.viewed.views.get(dimension)
            {
                areas.extend(
                    view.sources
                        .iter()
                        .map(|&(centre, reach)| (i, centre, reach)),
                );
            }
        }
        areas
    }

    /// Tell the chunk encoder which columns two or more players are sent: what is sent there may
    /// be sent again, and nothing else is kept. Once a tick.
    pub(in crate::lan) fn update_retention(&mut self) {
        use super::chunk_cache::{Gate, Policy};
        let policy = Policy::get();
        if policy.legacy || policy.gate != Gate::Overlap {
            self.encoder.set_retain_wire(self.guests.len() > 1);
            return;
        }
        if self.views_checked == self.ticks {
            return;
        }
        self.views_checked = self.ticks;
        let mut areas = self.level_areas();
        let zones = super::chunk_cache::overlap_zones(&mut areas);
        // The players behind the zones size the caches' budget (a crowd's overlap is every pair
        // of it, so the count is made once the zones are many, from the areas).
        let sharing = if zones.is_empty() {
            0
        } else if areas.len() > 256 {
            areas.len()
        } else {
            super::chunk_cache::overlapping_players(&areas)
        };
        super::chunk_cache::set_overlapping(sharing);
        self.encoder.set_zones(zones);
    }

    /// Once a tick: age the chunk caches, and now and then record how they and the players'
    /// views stand (`HORIZON_CHUNK_STATS`).
    fn maintain_chunk_caches(&mut self) {
        self.encoder.maintain();
        super::conn::sweep_shared_frames();
        if super::chunk_cache::Policy::get().stats_every != 0 && self.ticks.is_multiple_of(20) {
            let stats = super::chunk_cache::stats();
            let areas = self.level_areas();
            stats.guests.store(self.guests.len(), Ordering::Relaxed);
            stats.guests_overlapping.store(
                super::chunk_cache::overlapping_players(&areas),
                Ordering::Relaxed,
            );
            let queued: usize = self.guests.iter().map(|g| g.sender.queued().1).sum();
            stats.queued_bytes.store(queued, Ordering::Relaxed);
            stats.peak_queued_bytes.fetch_max(queued, Ordering::Relaxed);
            super::chunk_cache::log_if_due();
        }
    }

    /// Where the far ring reads the level in place from: its saves, before each of its ticks.
    pub fn far_level(&mut self, save: &Arc<crate::save::SaveDir>) {
        if let Some(far) = self.far.as_mut() {
            far.set_level(&self.config.dimension, save, &self.encoder);
        }
    }
    /// PlayerList.setSimulationDistance.
    pub fn set_simulation_distance(&mut self, distance: i32) {
        self.config.simulation_distance = distance;
        self.broadcast(&C::SetSimulationDistance(play::Distance { distance }));
        self.guests.update_where(
            |g| g.distances_told.is_some(),
            |g| {
                if let Some(told) = &mut g.distances_told {
                    told.simulation = distance;
                }
            },
        );
    }
    /// Resolve a player attachment holder in the level in place.
    pub fn holder_guest(&self, uuid: u128, dimension: &str) -> Option<&Guest> {
        match self.guests.uuid_row_info(uuid)? {
            (first, 1) => {
                let g = &self.guests[first];
                (g.placed && (g.participates_online() || g.dimension == dimension)).then_some(g)
            }
            (first, _) => self.guests[first..]
                .iter()
                .find(|g| g.placed && g.uuid == uuid && g.participates_online())
                .or_else(|| {
                    self.guests[first..].iter().find(|g| {
                        g.placed
                            && g.uuid == uuid
                            && !g.participates_online()
                            && g.dimension == dimension
                    })
                }),
        }
    }

    /// Resolve a placed guest by UUID across any level, preferring an online player, then a
    /// fake player in `preferred_dimension`, then a placed fake player in another level.
    pub fn holder_guest_any_level(&self, uuid: u128, preferred_dimension: &str) -> Option<&Guest> {
        self.holder_guest(uuid, preferred_dimension).or_else(|| {
            match self.guests.uuid_row_info(uuid)? {
                (first, 1) => {
                    let g = &self.guests[first];
                    g.placed.then_some(g)
                }
                (first, _) => self.guests[first..]
                    .iter()
                    .find(|g| g.placed && g.uuid == uuid),
            }
        })
    }

    /// Placed network players in join order.
    pub fn online_players(&self) -> impl Iterator<Item = &Guest> {
        self.guests
            .simulation_iter()
            .filter(|g| g.placed && g.participates_online())
    }
    /// The active dedicated-server virtual operator guest, if spawned.
    pub fn virtual_operator(&self) -> Option<&Guest> {
        self.guests
            .iter()
            .find(|g| g.placed && g.is_virtual_operator())
    }
    /// A placed guest eligible to receive direct packets (online network player or active virtual
    /// operator), matched by UUID. Never falls back to a virtual operator while a real network
    /// player with the same UUID is connecting or present.
    pub fn packet_recipient(&self, uuid: u128) -> Option<&Guest> {
        if let Some(online) = self.guests.find_by_uuid(uuid, |g| g.participates_online()) {
            return online.placed.then_some(online);
        }
        self.guests
            .find_by_uuid(uuid, |g| g.placed && g.is_virtual_operator())
    }
    /// [`Self::online_players`] whose name is `name` in any ASCII case, in the same order, from the guests' name
    /// index: a lookup by name (`PlayerList.getPlayerByName`) no longer visits every player.
    pub fn online_players_named(&self, name: &str) -> impl Iterator<Item = &Guest> {
        self.guests
            .name_indexes(name)
            .map(move |i| &self.guests[i])
            .filter(|g| g.placed && g.participates_online())
    }
    /// The number of network guests, including those still joining.
    pub fn online_count(&self) -> usize {
        self.guests
            .simulation_iter()
            .filter(|g| g.participates_online())
            .count()
    }
    /// [`Self::online_count`] and the players a resident region holds on its thread (`away`, still in the
    /// server's roster: one who left is not): who the dedicated server's empty pause counts. Without regions
    /// nobody is away, and this is `online_count`.
    pub fn online_or_away_count(&self) -> usize {
        self.online_count()
            + self
                .away
                .iter()
                .filter(|&&c| self.guest(c).is_none() && self.lan.shared.roster_has(c))
                .count()
    }
    /// Whether every player on the server still waits for its first view, as when there is none.
    /// One a region holds counts as playing: its region ticks on the workers.
    pub fn only_first_views(&self) -> bool {
        let waiting = self
            .guests
            .simulation_iter()
            .filter(|g| g.participates_online() && !g.view_sent)
            .count();
        self.online_or_away_count() == waiting
    }
    /// Whether an online guest is placed in the level in place (`config.dimension`).
    pub fn here(&self, g: &Guest) -> bool {
        g.placed_in(&self.config.dimension)
    }
    /// How many passes the level in place's entity tracking has run (None before its first).
    pub fn tracking_ticks(&self) -> Option<u32> {
        self.entities
            .get(&self.config.dimension)
            .map(Entities::ticks)
    }
    /// Whether a guest is sent the level in place: the players placed in it, and
    /// the held ones, which look at it without being part of it.
    pub fn watches(&self, g: &Guest) -> bool {
        g.watches_level(&self.config.dimension)
    }
    /// Whether anyone is sent the entities of the level in place: a guest that watches it, or one
    /// whose client views it from another.
    pub fn level_tracked(&self) -> bool {
        self.guests.iter().any(|g| self.watches(g)) || self.viewed_here()
    }
    /// The chunk under each player the level in place has to keep loaded: the players placed in
    /// it and the held ones, which are sent its chunks too ([`Self::watches`]), whose `loads`
    /// says so (a spectator may not load chunks). A server with only a held player must load
    /// and generate the world around it, or the player waits for ever for its world.
    pub fn loading_chunks(
        &self,
        loads: impl Fn(&Guest) -> bool,
    ) -> impl Iterator<Item = (i32, i32)> {
        self.guests
            .simulation_iter()
            .filter(move |g| self.watches(g) && loads(g))
            // A mod's view centre loads as the player's chunk does; the player's own stays loaded.
            .flat_map(|g| std::iter::once(g.chunk()).chain(g.view_center))
    }
    /// `PlayerList.broadcastAll(packet, dimension)`: the players in the level in place.
    pub fn broadcast_level(&self, packet: &C) {
        let mut body = None;
        for g in self.guests.simulation_iter().filter(|g| self.watches(g)) {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// [`Self::broadcast_level`] of a weather change, except to the players a mod gave a weather
    /// of their own (`Guest::weather_override`), whose client keeps it.
    fn broadcast_weather(&self, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| self.watches(g) && g.weather_override.is_none())
        {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// [`Self::broadcast_level`] of a clock change (`packet`, a jump or a new `rate` of the level's
    /// clock). A player a mod gave a time of their own (`Guest::time_override`) is sent their own
    /// clock again when it is an offset to the level's, and nothing when it is a fixed time.
    fn broadcast_clock(&self, world: &World, rate: f32, packet: &C) {
        let mut body = None;
        for g in self.guests.simulation_iter().filter(|g| self.watches(g)) {
            match g.time_override {
                None => {
                    let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
                    g.sender.send_many([body.clone()]);
                }
                Some((_, true)) => g
                    .sender
                    .send(self.time_packet_for(world, rate, g.time_override).encode()),
                Some((_, false)) => {}
            }
        }
    }
    /// `Player#setPlayerWeather` / `resetPlayerWeather`: gives the guest at `i` the rain and
    /// thunder levels `weather` (rain above 0 is raining), or with None the level's own
    /// (`level`: raining, rain level, thunder level) again, and sends them at once. The level's
    /// weather changes no longer reach the guest while it has one.
    pub fn set_guest_weather(
        &mut self,
        i: usize,
        weather: Option<(f32, f32)>,
        level: (bool, f32, f32),
    ) {
        self.guests.update(i, |g| g.weather_override = weather);
        let (raining, rain, thunder) = match weather {
            Some((rain, thunder)) => (rain > 0.0, rain, thunder),
            None => level,
        };
        let g = &self.guests[i];
        for (event, param) in [
            (
                if raining {
                    game_event::START_RAINING
                } else {
                    game_event::STOP_RAINING
                },
                0.0,
            ),
            (game_event::RAIN_LEVEL, rain),
            (game_event::THUNDER_LEVEL, thunder),
        ] {
            g.send(&C::GameEvent(play::GameEvent { event, param }));
        }
    }
    /// `Player#setPlayerTime` / `resetPlayerTime`: gives the guest at `i` the day time `time`
    /// (ticks and whether they are an offset to the level's clock), or with None the level's own,
    /// and sends its clocks at once.
    pub fn set_guest_time(
        &mut self,
        i: usize,
        time: Option<(i64, bool)>,
        world: &World,
        rate: f32,
    ) {
        self.guests.update(i, |g| g.time_override = time);
        self.guests[i].send(&self.time_packet_for(world, rate, time));
    }
    /// `DedicatedServer.sendLowDiskSpaceWarning`: the players with
    /// `PermissionLevel.ADMINS` (3) or more get `ClientboundLowDiskSpaceWarningPacket`.
    pub fn send_low_disk_space_warning(&self) {
        self.send_to_players(
            &C::LowDiskSpaceWarning(horizon_protocol::packets::Empty),
            |_, _, permission| permission >= 3,
        );
    }
    /// Sends `packet` to the placed players of the whole server that `hears` picks by connection, UUID and
    /// permission level: this hub's own and those of the other hubs (a region holds them), as
    /// `PlayerList.getPlayers()` is every player.
    pub(super) fn send_to_players(&self, packet: &C, hears: impl Fn(u32, u128, u8) -> bool) {
        let mut body = None;
        let mut send = |sender: &super::PlayerSender| {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            sender.send_many([body.clone()]);
        };
        self.guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .filter(|g| hears(g.conn, g.uuid, g.permission))
            .for_each(|g| send(&g.sender));
        self.roster_others_list()
            .iter()
            .filter(|e| hears(e.conn, e.uuid, e.permission))
            .for_each(|e| send(&e.sender));
    }
    pub fn broadcast_except(&self, conn: u32, packet: &C) {
        let mut body = None;
        for g in self
            .guests
            .simulation_iter()
            .filter(|g| g.placed && g.conn != conn && g.participates_online())
        {
            let body = body.get_or_insert_with(|| super::Body::shared(packet.encode()));
            g.sender.send_many([body.clone()]);
        }
    }
    /// PlayerList.broadcastSystemMessage.
    pub fn system_message(&self, content: Tag) {
        self.system_message_to(content, |_| true);
    }
    /// A system message for the guests `hears` picks by name
    /// (`PlayerList.broadcastSystemToTeam` and its kin).
    pub fn system_message_to(&self, content: Tag, hears: impl Fn(&str) -> bool) {
        self.send_system(
            content,
            |g| g.participates_online() && hears(&g.name),
            |e| e.info.name.as_deref().is_some_and(&hears),
        );
    }
    /// A system message for the placed guests `to` picks and remote-region players `remote` picks.
    pub fn system_message_to_guests(
        &self,
        content: Tag,
        to: impl FnMut(&Guest) -> bool,
        remote: impl FnMut(&super::RosterEntry) -> bool,
    ) {
        self.send_system(content, to, remote);
    }
    /// A system message about `actor` (advancements, deaths): when `actor` is hidden via
    /// `player_hide` / `player_hide_node`, delivery is scoped to `actor` and viewers who can see
    /// `actor` (`sees_from` locally, `sees` across regions) in addition to `hears`. When `actor`
    /// is not hidden, identical to [`Self::system_message_to`].
    pub fn system_message_about(&self, actor: u128, content: Tag, hears: impl Fn(&str) -> bool) {
        self.system_line_about(actor, None, content, hears);
    }
    /// [`Self::system_message_about`] for a `line` (a death or an advancement): a player who asked not to be sent
    /// that line (`player_hide_messages`) is not sent it.
    pub fn system_line_about(
        &self,
        actor: u128,
        line: Option<SystemLine>,
        content: Tag,
        hears: impl Fn(&str) -> bool,
    ) {
        let kept =
            |uuid: u128| uuid == actor || line.is_none_or(|l| !self.lan.shared.hides_line(uuid, l));
        if self.hidden.contains_key(&actor) {
            self.system_message_to_guests(
                content,
                |g| {
                    g.participates_online()
                        && (g.uuid == actor || self.sees_from(g, actor))
                        && hears(&g.name)
                        && kept(g.uuid)
                },
                |e| {
                    (e.uuid == actor || self.sees(e.permission, actor))
                        && e.info.name.as_deref().is_some_and(&hears)
                        && kept(e.uuid)
                },
            );
        } else {
            self.system_message_to_guests(
                content,
                |g| g.participates_online() && hears(&g.name) && kept(g.uuid),
                |e| e.info.name.as_deref().is_some_and(&hears) && kept(e.uuid),
            );
        }
    }
    /// `ServerPlayer.sendSystemMessage` to the guest with `uuid`, in any dimension.
    pub fn system_message_to_player(&self, uuid: u128, content: Tag) {
        self.send_system(
            content,
            |g| g.receives_packets() && g.uuid == uuid,
            |e| e.uuid == uuid,
        );
    }
    /// `ServerPlayer.sendSystemMessage(Component, false)` to the placed guests `to` picks: not to one whose
    /// chat is hidden (`acceptsSystemMessages`: HIDDEN, 2, takes only an overlay). The players of the other hubs
    /// (other regions, the server's thread) are sent it too when `remote` picks them from the shared roster: a
    /// death or a message to everyone reaches every region's players.
    fn send_system(
        &self,
        content: Tag,
        mut to: impl FnMut(&Guest) -> bool,
        mut remote: impl FnMut(&super::RosterEntry) -> bool,
    ) {
        let body = super::Body::shared(
            C::SystemChat(play::SystemChat {
                content,
                overlay: false,
            })
            .encode(),
        );
        for g in self
            .guests
            .iter()
            .filter(|g| g.placed && g.info.chat_visibility != 2 && to(g))
        {
            g.sender.send_many([body.clone()]);
        }
        for e in self.remote_roster() {
            if remote(&e) {
                e.sender.send(body.to_vec());
            }
        }
    }
    /// `ServerPlayer.sendOverlayMessage` to every guest (the action bar).
    pub fn overlay_message(&self, content: Tag) {
        self.broadcast(&C::SystemChat(play::SystemChat {
            content,
            overlay: true,
        }));
    }
    /// Reported sleep counts from resident regions in `dim`.
    pub fn away_sleep_for(&self, dim: &str) -> (i64, i64, i64) {
        self.away_sleep.get(dim).copied().unwrap_or((0, 0, 0))
    }
    /// Sets reported sleep counts from resident regions in `dim`.
    pub fn set_away_sleep(&mut self, dim: &str, counts: (i64, i64, i64)) {
        if counts == (0, 0, 0) {
            self.away_sleep.remove(dim);
        } else {
            self.away_sleep.insert(dim.to_owned(), counts);
        }
    }
    /// Subtracts a region's reported sleep counts from `dim`'s total when that region ends or lands.
    pub fn take_away_sleep(&mut self, dim: &str, delta: (i64, i64, i64)) {
        let current = self.away_sleep_for(dim);
        let next = (
            (current.0 - delta.0).max(0),
            (current.1 - delta.1).max(0),
            (current.2 - delta.2).max(0),
        );
        self.set_away_sleep(dim, next);
    }
    /// Records a night-skip wake request for `dim`.
    pub fn request_wake(&mut self, dim: &str) {
        self.wake_request.insert(dim.to_owned());
    }
    /// Whether `dim` has a pending night-skip wake request.
    pub fn has_wake_request(&self, dim: &str) -> bool {
        self.wake_request.contains(dim)
    }
    /// Consumes a pending night-skip wake request for `dim`.
    pub fn take_wake_request(&mut self, dim: &str) -> bool {
        self.wake_request.remove(dim)
    }
    /// [`Self::overlay_message`] to the players of the level in place only
    /// (`ServerLevel.announceSleepStatus`'s `this.players`), including players
    /// in resident regions of the same dimension.
    pub fn overlay_message_here(&self, content: Tag) {
        let packet = C::SystemChat(play::SystemChat {
            content,
            overlay: true,
        });
        self.broadcast_to(
            &packet,
            self.guests.simulation_iter().filter(|g| self.here(g)),
        );
        let body = packet.encode();
        for e in self.remote_roster() {
            if e.place
                .as_ref()
                .is_some_and(|p| p.dimension == self.config.dimension.as_str())
            {
                e.sender.send(body.clone());
            }
        }
    }
    /// A chat message from the host (a disguised chat: the host has no connection to sign with).
    pub fn chat(&self, sender: &str, text: &str) {
        self.broadcast(&C::DisguisedChat(play::DisguisedChat {
            message: literal(text),
            chat_type: play::ChatTypeBound {
                chat_type: play::ChatTypeHolder::Registry(self.chat_type),
                name: literal(sender),
                target: None,
            },
        }));
    }
    /// Every online player visible to `viewer` (this hub's placed players and the other hubs'
    /// players from the shared roster). When `viewer` is `None` (a privileged source such as the
    /// server console), every online player is returned.
    pub fn visible_online_players(&self, viewer: Option<&Guest>) -> Vec<(u128, String)> {
        let Some(viewer) = viewer else {
            let all = self.lan.shared.roster_far_all(|_| false);
            return all.into_iter().map(|p| (p.uuid, p.name)).collect();
        };
        let mut players = Vec::new();
        self.lan.shared.roster_seen(&self.sight(viewer), |e, seen| {
            if seen {
                players.push((e.uuid, e.name.clone()));
            }
        });
        players
    }
    /// ListPlayersCommand's reply: the players in join order (the host of a
    /// LAN world first), as display names (Player.getDisplayName, with the
    /// team's colour and affixes) or names with ids, joined by
    /// gray commas (ComponentUtils.formatList).
    pub fn list_reply(&self, uuids: bool) -> Tag {
        self.list_reply_for(None, uuids)
    }
    /// [`Self::list_reply`] scoped to `viewer` when given (hiding vanished players the viewer
    /// cannot see), and including players held by other hubs when regions are enabled.
    pub fn list_reply_for(&self, viewer: Option<&Guest>, uuids: bool) -> Tag {
        let players = self.visible_online_players(viewer);
        let format = |(uuid, name): &(u128, String)| {
            if uuids {
                Tag::compound([
                    ("translate", string("commands.list.nameAndId")),
                    (
                        "with",
                        Tag::List(vec![
                            string(name),
                            string(&horizon_protocol::crypto::uuid_string(*uuid)),
                        ]),
                    ),
                ])
            } else {
                self.player_display_name(*uuid, name)
            }
        };
        let names = match players.len() {
            0 => string(""),
            1 => format(&players[0]),
            _ => {
                let mut extra = Vec::new();
                for (k, p) in players.iter().enumerate() {
                    if k > 0 {
                        extra.push(Tag::compound([
                            ("text", string(", ")),
                            ("color", string("gray")),
                        ]));
                    }
                    extra.push(format(p));
                }
                Tag::compound([("text", string("")), ("extra", Tag::List(extra))])
            }
        };
        Tag::compound([
            ("translate", string("commands.list.players")),
            (
                "with",
                Tag::List(vec![
                    Tag::Int(players.len() as i32),
                    Tag::Int(self.lan.shared.max_players() as i32),
                    names,
                ]),
            ),
        ])
    }

    /// SayCommand from a source without a player: a disguised chat of type
    /// say_command named after the source, reaching both local guests and
    /// players held by other regions via the shared roster.
    pub fn say(&self, source: &str, text: &str) {
        let bound = self.bind_chat_type("say_command", literal(source), None);
        self.broadcast_source_chat(&bound, literal(text), None, &[]);
    }
    /// Disconnect a guest with a reason (ServerGamePacketListenerImpl.disconnect), once
    /// ([`Guest::begin_disconnect`]): a guest already on the way out keeps its first reason.
    pub fn kick(&mut self, conn: u32, reason: Tag) {
        let text = self.english(&reason);
        let started = self.update_guest(conn, |g| {
            g.begin_disconnect(text.clone(), reason)
                .then(|| (g.uuid, g.name.clone()))
        });
        if let Some((player, name)) = started.flatten() {
            self.pending_kicks.push(HostEvent::Kicked {
                conn,
                player,
                name,
                reason: text,
            });
        }
    }

    /// `TransferCommand.transfer`: the guest's client is handed to another
    /// server (`ClientboundTransferPacket`, the play state's `Transfer`); the
    /// client closes the connection and logs in there. Nothing disconnects the
    /// player here: as in vanilla, the close comes from the client.
    pub fn transfer(&self, conn: u32, host: &str, port: i32) {
        self.send_to(
            conn,
            &C::Transfer(horizon_protocol::packets::configuration::Transfer {
                host: host.to_owned(),
                port,
                properties: Vec::new(),
            }),
        );
    }

    /// Disconnects the held player `uuid` and nothing else: no save (it was
    /// never placed), no word to anyone (no one was told of it). Returns whether
    /// there was one.
    pub fn drop_held(&mut self, uuid: u128) -> bool {
        let Some(index) = self
            .guests
            .find_index_by_uuid(uuid, |g| g.held && !g.placed)
        else {
            return false;
        };
        self.guests.update(index, |g| {
            // Neither a confirm nor an import may take it while its connection closes.
            g.imported = false;
            if g.left_reason.is_empty() {
                g.left_reason = "dropped before its hand-over".to_owned();
            }
            g.sender
                .disconnect(translatable("multiplayer.disconnect.generic", &[]));
            true
        })
    }

    /// Lets go of what a proxy that stopped answering left behind: the players
    /// it said would come and did not, the held players whose hand-over never
    /// finished, and the freezes no hand-over ended. None may last for ever, and
    /// a held player goes without a word to anyone, since no one was told of it.
    fn expire_arrivals(&mut self, events: &mut Vec<HostEvent>) {
        // Off: nothing to do (and no player can be frozen).
        let Some(transfers) = &self.transfers else {
            return;
        };
        for uuid in transfers.table().expire(std::time::Instant::now()) {
            events.push(HostEvent::Warn(format!(
                "player {} was expected from another server and never came",
                horizon_protocol::crypto::uuid_string(uuid)
            )));
        }
        let (max, max_hold) = (
            transfers.settings.max_freeze_ticks,
            transfers.settings.max_hold_ticks,
        );
        // Not one already kicked or dropped: its connection may take a while to close,
        // and it must not be kicked (and reported) again on every tick.
        let stale: Vec<u32> = self
            .guests
            .iter()
            .filter(|g| {
                g.held
                    && !g.placed
                    && g.left_reason.is_empty()
                    && super::arrivals::held_too_long(g.held_since, self.ticks, max_hold)
            })
            .map(|g| g.conn)
            .collect();
        for conn in stale {
            if let Some(g) = self.guest(conn) {
                events.push(HostEvent::Warn(format!(
                    "{} was held for {max_hold} ticks and the hand-over never finished: dropped",
                    g.name,
                )));
            }
            self.kick(conn, translatable("disconnect.timeout", &[]));
        }
        self.guests.update_all(|g| {
            let Some(h) = &g.handover else {
                return;
            };
            // A frozen player takes no damage, but the void and `/kill` still kill: its
            // record is then not what is left of it, and `player-release moved` must fail.
            if g.dead {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} died while frozen for a hand-over: the hand-over is over",
                    g.name,
                )));
            } else if super::arrivals::frozen_too_long(h.since, self.ticks, max) {
                g.handover = None;
                events.push(HostEvent::Warn(format!(
                    "{} was frozen for a hand-over for {max} ticks and nothing finished it: let go",
                    g.name,
                )));
            }
        });
    }

    /// [`Hub::sees`] for the viewer `viewer`: a player hidden by a permission node is seen by the
    /// viewers the game found it grants (`Tracker::sees_hidden`).
    pub fn sees_from(&self, viewer: &Guest, uuid: u128) -> bool {
        self.sees(viewer.permission, uuid)
            || (self.node_hidden.contains_key(&uuid)
                && viewer.tracker.sees_hidden(uuid)
                && !self.is_refreshing(uuid))
    }

    /// Whether `viewer` can see `target` as a live entity (neither hidden by vanish level/node
    /// without a grant nor hidden per-viewer via `entity_set_visible_to`).
    pub fn viewer_sees_guest(&self, viewer: &Guest, target: &Guest) -> bool {
        self.sees_from(viewer, target.uuid) && !viewer.tracker.entity_hidden(target.uuid)
    }

    /// Melee must not deliver a blow or knockback from a vanished attacker.
    /// Right-click tools only require that the user can see the target.
    pub fn guests_can_melee(&self, attacker: &Guest, target: &Guest) -> bool {
        self.viewer_sees_guest(attacker, target) && self.sees_from(target, attacker.uuid)
    }

    /// Whether the staff tools vanished the player `uuid`.
    pub fn staff_vanished(&self, uuid: u128) -> bool {
        self.node_hidden
            .get(&uuid)
            .is_some_and(|node| node.name == "staff-tools.vanish.see")
    }

    /// [`super::Shared::mark_joined`].
    pub fn mark_joined(&self, uuid: u128) {
        self.lan.shared.mark_joined(uuid);
    }

    /// Whether the entity `id` is a player the staff tools vanished.
    pub fn vanished_entity(&self, id: u32) -> bool {
        self.guests
            .iter()
            .any(|g| g.entity_id as u32 == id && self.staff_vanished(g.uuid))
    }

    /// Whether the player `uuid` is being sent again (`refresh_player`), out of everyone's sight.
    pub fn is_refreshing(&self, uuid: u128) -> bool {
        self.refresh_pending(uuid)
    }
    fn refresh_pending(&self, uuid: u128) -> bool {
        self.refreshing.iter().any(|r| r.0 == uuid)
    }

    /// Whether a player of `permission` sees the player `uuid`: not one a
    /// native mod hid from players below a higher level.
    pub fn sees(&self, permission: u8, uuid: u128) -> bool {
        // A player being sent again (`refresh_player`) is out of everyone's lists for that time; the level a
        // mod hid them at is a separate thing and stays what the mod set.
        !self.refresh_pending(uuid)
            && self
                .hidden
                .get(&uuid)
                .is_none_or(|&level| permission >= level)
    }

    /// Paper's `Player.hideEntity` and `showEntity`: the entity `entity` is never paired with
    /// the client of the placed player `viewer` while hidden (`Tracker::hidden`), and is paired
    /// again once shown. `None` when no such player is placed; otherwise whether it changed. A
    /// change has the tracker check that client's pairs again on the next pass. Kept until the
    /// player leaves.
    pub fn set_entity_hidden_from(
        &mut self,
        viewer: u128,
        entity: u128,
        hidden: bool,
    ) -> Option<bool> {
        self.guests.update_by_uuid(
            viewer,
            |g| g.placed,
            |g| {
                let changed = g.tracker.set_entity_hidden(entity, hidden);
                g.moved |= changed;
                changed
            },
        )
    }
    /// Runs `f` on the entity tracker of the placed player `viewer`; `None` when there is none.
    /// A native mod keeps per-client entity state there (data it watches, fake entities).
    pub fn with_viewer_tracker<R>(
        &mut self,
        viewer: u128,
        f: impl FnOnce(&mut super::entity::Tracker) -> R,
    ) -> Option<R> {
        self.guests
            .update_by_uuid(viewer, |g| g.placed, |g| f(&mut g.tracker))
    }
    /// An entity type's registry id by name, for a fake entity.
    pub fn entity_type_id(&mut self, kind: &str) -> Option<i32> {
        entity_type(&mut self.entity_types, &self.sync, kind)
    }
    /// Whether `Player.hideEntity` hid the entity `entity` from the placed player `viewer`.
    pub fn entity_hidden_from(&self, viewer: u128, entity: u128) -> Option<bool> {
        let guest = self.guests.find_by_uuid(viewer, |g| g.placed)?;
        Some(guest.tracker.entity_hidden(entity))
    }

    fn player_info(&self, uuid: u128, name: &str, mode: i32, latency: i32) -> play::PlayerInfo {
        let guest = self.guests.find_by_uuid(uuid, |g| g.participates_online());
        play::PlayerInfo {
            uuid,
            name: Some(
                guest
                    .and_then(|g| g.profile_name.clone())
                    .unwrap_or_else(|| name.to_owned()),
            ),
            properties: guest
                .map(|g| {
                    listed_properties(
                        &g.properties,
                        &g.profile_overrides,
                        self.singleplayer_owner == Some(g.uuid),
                        self.lan.shared.config.owner_profile.as_deref(),
                    )
                })
                .unwrap_or_default(),
            chat_session: guest.and_then(|g| g.chain.session()).map(|s| s.data()),
            game_mode: Some(mode),
            listed: Some(true),
            latency: Some(latency),
            display_name: Some(self.tab_list_name(uuid, name)),
            list_order: Some(0),
            show_hat: Some(guest.is_none_or(|g| g.info.model_customisation & 0x40 != 0)),
        }
    }
    /// ServerPlayer.getTabListDisplayName: a mod's list name, else the nickname, if any, as
    /// mods format it.
    /// The Tab list name before the format hook: a mod's list name, else the nickname.
    fn tab_list_base(&self, uuid: u128) -> Option<crate::text::Text> {
        self.list_names
            .get(&uuid)
            .cloned()
            .or_else(|| self.nicknames.get(&uuid).map(crate::text::Text::literal))
    }
    fn tab_list_name(&self, uuid: u128, name: &str) -> Option<Tag> {
        let mut display_name = self.tab_list_base(uuid);
        native_player_tab_list_name_format(&self.loop_context, uuid, name, &mut display_name);
        display_name.map(|text| crate::scoreboard::component_tag(&text.component()))
    }
    // ---- joining -------------------------------------------------------

    fn admit(&mut self, j: super::Joined, ctx: &mut TickCtx) -> u32 {
        // The game's ids are taken by incrementing first: the current value
        // is the last id in use (the host's own, right after opening to LAN).
        *ctx.next_entity += 1;
        let entity_id = *ctx.next_entity as i32;
        let conn = j.conn;
        let mut guest = Guest::new(j, entity_id, ctx.spawn, self.config.view_distance);
        guest.restart_grace = self
            .lan
            .shared
            .restart
            .lock()
            .unwrap()
            .grant(guest.uuid, std::time::Instant::now());
        self.bind_raw_player(&guest, entity_id);
        guest.last_action_tick = self.ticks;
        guest.game_mode = self.config.default_game_mode;
        guest.abilities.update_for_mode(guest.game_mode);
        guest.permission = self.default_permission(guest.uuid);
        guest.joined_tick = self.ticks;
        guest.position = ctx.spawn;
        guest.previous_position = ctx.spawn;
        guest.dimension = self.config.dimension.as_str().into();
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.admitted(&mut guest, self.ticks);
        }
        self.guests.push(guest);
        conn
    }

    /// The permission level a player gets: an integrated server gives every
    /// guest the game masters' level when commands are allowed
    /// (IntegratedServer.setGuestCommandAccess); a dedicated server its
    /// operators' level (`ops`).
    fn default_permission(&self, uuid: u128) -> u8 {
        if self.config.integrated {
            // IntegratedServer.getProfilePermissions / getCustomPermissionLevel.
            let guests = if self.config.guest_commands { 2 } else { 0 };
            self.ops.get(&uuid).copied().unwrap_or(guests)
        } else {
            self.ops.get(&uuid).copied().unwrap_or(0)
        }
    }

    /// PlayerList.placeNewPlayer for a guest whose saved state is loaded.
    pub fn place_new_player(&mut self, conn: u32, ctx: &mut TickCtx) {
        self.place_new_player_with(conn, ctx, true);
    }

    /// [`Self::place_new_player`], with the command tree left out when `send_tree` is false: the
    /// game then asks the permission nodes with the player placed and sends the tree itself
    /// (`send_commands`).
    pub fn place_new_player_with(&mut self, conn: u32, ctx: &mut TickCtx, send_tree: bool) {
        let Some(i) = self.guests.connection_index(conn) else {
            return;
        };
        if !self.guests[i].participates_online() {
            return;
        }
        let (name, uuid, entity_id) = {
            let g = &self.guests[i];
            (g.name.clone(), g.uuid, g.entity_id)
        };
        // A player whose login used up a proxy's expectation (`arrivals`, as the
        // login started) is held: it gets the whole join sequence, so it can build
        // its picture of the world, but no one else is told about it.
        if self.guests[i].expected {
            self.guests.update(i, |g| {
                g.held = true;
                g.held_since = self.ticks;
            });
        }
        let levels = self.level_keys();
        let distances = self.distances();
        self.guests.update(i, |g| {
            g.viewed.logged_in_with(levels.clone());
            g.distances_told = Some(distances);
        });
        let held = self.guests[i].held;
        let g = &self.guests[i];
        g.send(&C::Login(play::Login {
            player_id: entity_id,
            hardcore: self.config.hardcore,
            levels,
            max_players: i32::try_from(self.lan.shared.max_players()).unwrap_or(i32::MAX),
            chunk_radius: self.chunk_radius(),
            simulation_distance: self.config.simulation_distance,
            reduced_debug_info: self.reduced_debug_info,
            show_death_screen: !self.immediate_respawn,
            limited_crafting: self.limited_crafting,
            spawn: self.spawn_info(i, 0, ctx.sea_level),
            // MinecraftServer.usesAuthentication, enforceSecureProfile.
            online_mode: self.lan.shared.config.online.is_some(),
            enforces_secure_chat: self.enforces_secure_chat(),
        }));
        g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        g.send(&g.abilities_packet());
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        crate::data_maps_net::reload_connection(&g.sender, g.brand == "horizon");
        // PlayerList.placeNewPlayer: ClientboundUpdateRecipesPacket.
        g.send(&raw(ids::UPDATE_RECIPES, self.sync.recipes.clone()));
        // OnDatapackSyncEvent.sendRecipes: the recipes the native mods asked
        // for, to a Horizon client only.
        if g.brand == "horizon" {
            super::recipes::send_content(g);
            super::recipes::advertise_viewer_channels(g);
        }
        // PlayerList.sendPlayerPermissionLevel, then the recipe book. A deferred tree follows once
        // the player is placed: the game asks the permission nodes with the player there and
        // sends it, so the first tree never rests on a lookup that missed.
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        self.send_initial_recipe_book(i);
        // PlayerList.placeNewPlayer broadcasts the join line before
        // players.add: the others read it, the newcomer doesn't (nor those
        // a native mod hides it from). A held player is not announced, and
        // not placed.
        if !held {
            let line = self.joined_line(uuid, &name);
            self.tell_who_sees(uuid, SystemLine::Join, line);
            self.guests.update(i, |guest| guest.placed = true);
        }
        self.resend_teleport(i, None);
        let g = &self.guests[i];
        g.send(&C::ServerData(play::ServerData {
            motd: literal(&self.lan.shared.motd()),
            icon: self.lan.shared.config.favicon.clone(),
        }));
        // The player list: those here to the newcomer, and the newcomer to them; the players of the
        // other hubs at their next tick. A held player gets its list (it is shown the entities around
        // it, and a client adds a player only with its list entry) and is in no one else's.
        if !held {
            self.publish_guest(&self.guests[i]);
        }
        self.sync_tab_lists();
        self.send_level_info(i, ctx, true);
        // ServerLevel.addNewPlayer: the chunk tracking starts at the player (or a mod's view
        // centre, kept through a placement in the same level).
        self.guests.update(i, |g| {
            let (cx, cz) = g.view_chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.last_reported = (g.position, [g.yaw, g.pitch]);
        });
        self.send_active_effects(i);
        // ServerPlayer.sendPostEffects and initInventoryMenu.
        self.send_post_effects(i);
        self.send_inventory(i);
    }

    /// What an import changed, told to the held player's client the way a join tells it: game
    /// mode, abilities, held slot, a position to confirm, effects, inventory, and the player
    /// list as it is now (who came while it was held is in it).
    ///
    /// When the import moved the player to another chunk than the one its view was built around,
    /// the view is moved at once (the chunk centre is sent and the chunks out of reach are
    /// forgotten, as the next tick would do), and this returns true: the chunks around the new
    /// place are still to come, one batch at a time, and whoever reads them must wait for them.
    pub fn send_arrival_state(&mut self, i: usize) -> bool {
        let mode = self.guests[i].game_mode;
        // The effects the login sent from this server's own file and the import took away:
        // `send_active_effects` only adds, and the client would go on predicting with them.
        let gone: Vec<&'static str> = {
            let g = &self.guests[i];
            g.sent_effects
                .iter()
                .filter(|s| !g.effects.list.iter().any(|e| e.id == s.id))
                .map(|s| s.id)
                .collect()
        };
        for id in gone {
            if let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            {
                let g = &self.guests[i];
                g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                    id: g.entity_id,
                    effect,
                }));
            }
        }
        let recentered = self.guests[i]
            .center
            .is_some_and(|c| c != self.guests[i].view_chunk());
        if recentered {
            self.update_view(i, self.chunk_watches.recording());
        }
        let g = &self.guests[i];
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::CHANGE_GAME_MODE,
            param: mode as f32,
        }));
        g.send(&g.abilities_packet());
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.resend_teleport(i, None);
        self.send_active_effects(i);
        self.send_inventory(i);
        // The login sent the book of this server's file; the import may have brought another
        // (`ServerRecipeBook.sendInitialRecipeBook` replaces what the client has).
        self.send_initial_recipe_book(i);
        self.sync_tab_list(i);
        recentered
    }

    /// Places the held player at `i`: it is simulated, shown to the others and takes part from
    /// the next tick, when its first tick does what a new player's does (health, experience,
    /// advancements). Everyone gets its player-list entry, since everyone will be sent its entity
    /// (a client adds a player's entity only with its list entry); `announce` is the join line.
    pub fn place_arrival(&mut self, i: usize, announce: bool) {
        if !self.guests[i].held || self.guests[i].placed {
            return;
        }
        let guest = &self.guests[i];
        crate::data_maps_net::reload_connection(&guest.sender, guest.brand == "horizon");
        let (name, uuid, mode) = {
            let g = &self.guests[i];
            (g.name.clone(), g.uuid, g.game_mode)
        };
        if announce {
            let line = self.joined_line(uuid, &name);
            self.tell_who_sees(uuid, SystemLine::Join, line);
        }
        self.guests.update(i, |g| {
            g.held = false;
            g.imported = false;
            g.placed = true;
            g.placed_at = self.ticks;
            g.level_entered = self.ticks;
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.last_reported = (g.position, [g.yaw, g.pitch]);
        });
        self.publish_guest(&self.guests[i]);
        self.sync_tab_lists();
        // Its own entry is the login's: what the import changed of it.
        self.guests[i].send(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS & !1,
            entries: vec![self.player_info(uuid, &name, mode, 0)],
        }));
    }

    /// The guest index of the player `uuid` placed from the hand-over `id` (its import or
    /// confirmation committed): a retry of either, whose reply was lost, is answered the same.
    pub fn placed_arrival(&self, uuid: u128, id: u128) -> Option<usize> {
        self.guests
            .find_index_by_uuid(uuid, |g| g.placed && g.arrival_handover == Some(id))
    }

    /// The guest index of the held player `uuid` whose record of the hand-over `id` was
    /// imported, and that has not been dropped or kicked meanwhile.
    pub fn imported_arrival(&self, uuid: u128, id: u128) -> Result<usize, &'static str> {
        let Some(i) = self
            .guests
            .find_index_by_uuid(uuid, |g| g.held && !g.placed)
        else {
            return Err("no player with that unique id is held");
        };
        let g = &self.guests[i];
        if !g.left_reason.is_empty() {
            Err("that player is leaving")
        } else if !g.imported {
            Err("that player is held but its record has not been imported")
        } else if g.arrival_handover != Some(id) {
            Err("that player's record is of another hand-over")
        } else {
            Ok(i)
        }
    }

    /// Places the held player `uuid` whose record was imported without placing it
    /// (`player-confirm`). Returns whether the others were told it came, as the import asked.
    /// Refuses placement once the server has begun to stop, leaving the arrival held.
    ///
    /// What the client did since the import was not acted on, so it is put back where the
    /// server has it: the position to confirm again and the inventory.
    pub fn confirm_arrival(&mut self, uuid: u128, id: u128) -> Result<bool, &'static str> {
        if self.transfers.as_ref().is_some_and(|t| t.stopping) {
            return Err(super::arrivals::STOPPING);
        }
        let i = self.imported_arrival(uuid, id)?;
        let announce = self.guests[i].arrival_announce;
        self.resend_teleport(i, None);
        self.send_inventory(i);
        self.place_arrival(i, announce);
        Ok(announce)
    }

    /// `ServerPlayer.sendPostEffects`: the player's `/posteffect` chains.
    pub fn send_post_effects(&mut self, i: usize) {
        self.guests.update(i, |g| {
            g.post_effects_dirty = false;
            let effects = g.post_effects.clone();
            g.send(&C::PostEffects(play::PostEffects { effects }));
        })
    }

    /// ClientboundUpdateMobEffectPacket for one of the guest's effects.
    fn send_effect(&mut self, i: usize, e: &EffectInstance, blend: bool) -> Option<SentEffect> {
        let effect = self
            .sync
            .id("minecraft:mob_effect", crate::brewing::namespaced(e.id))?;
        let flags = PlayerEffects::flags(e);
        let g = &self.guests[i];
        g.send(&C::UpdateMobEffect(play::UpdateMobEffect {
            id: g.entity_id,
            effect,
            amplifier: e.amplifier,
            duration: e.duration,
            flags: flags | if blend { 8 } else { 0 },
        }));
        Some(SentEffect {
            id: e.id,
            amplifier: e.amplifier,
            flags,
            duration: e.duration,
            tick_count: g.effects.tick_count,
        })
    }

    /// PlayerList.sendActivePlayerEffects: every effect, unblended, when the
    /// player is placed (or respawns).
    pub fn send_active_effects(&mut self, i: usize) {
        let effects = self.guests[i].effects.list.clone();
        let sent = effects
            .iter()
            .filter_map(|e| self.send_effect(i, e, false))
            .collect();
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }

    /// ServerPlayer.onEffectAdded (blended), onEffectUpdated and
    /// onEffectsRemoved, from what changed since the client was told: an
    /// effect that only counted down is not sent again, except at every
    /// 600 ticks left (`LivingEntity.tickEffects`).
    /// `sync_effects` for every player at once: what a command changed
    /// leaves with its feedback (ServerPlayer.onEffectAdded sends at once),
    /// not after the tick's countdown.
    pub fn sync_all_effects(&mut self) {
        for i in 0..self.guests.len() {
            if self.guests[i].placed {
                self.sync_effects(i);
            }
        }
    }
    fn sync_effects(&mut self, i: usize) {
        let g = &self.guests[i];
        let now = g.effects.tick_count;
        let needs_update = |e: &EffectInstance, s: &SentEffect| {
            let ticked = now.wrapping_sub(s.tick_count);
            let expected = if s.duration == -1 {
                -1
            } else {
                s.duration - ticked
            };
            let refresh = ticked > 0 && e.duration > 0 && e.duration % 600 == 0;
            s.amplifier != e.amplifier
                || s.flags != PlayerEffects::flags(e)
                || e.duration != expected
                || refresh
        };
        // Keep the original send ticks. Order matters too: a later clear removes
        // effects in sent order, and the diff below appends updates last.
        if g.effects.list.len() == g.sent_effects.len()
            && g.effects
                .list
                .iter()
                .zip(&g.sent_effects)
                .all(|(e, s)| e.id == s.id && !needs_update(e, s))
        {
            return;
        }
        let mut sent = Vec::with_capacity(g.effects.list.len());
        let mut changes = Vec::new();
        for e in &g.effects.list {
            match g.sent_effects.iter().find(|s| s.id == e.id) {
                None => changes.push((e.clone(), true)),
                Some(s) if needs_update(e, s) => changes.push((e.clone(), false)),
                Some(s) => sent.push(s.clone()),
            }
        }
        let removed: Vec<&'static str> = g
            .sent_effects
            .iter()
            .filter(|s| g.effects.get(s.id).is_none())
            .map(|s| s.id)
            .collect();
        for id in removed {
            let Some(effect) = self
                .sync
                .id("minecraft:mob_effect", crate::brewing::namespaced(id))
            else {
                continue;
            };
            let g = &self.guests[i];
            g.send(&C::RemoveMobEffect(play::RemoveMobEffect {
                id: g.entity_id,
                effect,
            }));
        }
        for (e, added) in changes {
            sent.extend(self.send_effect(i, &e, added));
        }
        {
            let value = sent;
            self.guests.update(i, |guest| guest.sent_effects = value);
        }
    }

    /// PlayerList.sendPlayerPermissionLevel: the op level as an entity event
    /// (24 + level), then the commands that level may use.
    fn send_permission_level(&self, i: usize) {
        self.send_level_event(i);
        self.send_commands(i);
    }

    /// The operator level entity event alone (`EntityEvent` 24 to 28), without the command tree.
    fn send_level_event(&self, i: usize) {
        let g = &self.guests[i];
        g.send(&C::EntityEvent(play::EntityEvent {
            id: g.entity_id,
            event: 24 + g.permission.min(4) as i8,
        }));
    }

    /// The permissions changed: tell everyone their level and commands again.
    pub fn resend_commands(&mut self) {
        self.refresh_permissions();
        // Players of one level with the same commands left out share one built tree.
        let mut shared = selector_sync::SharedTrees::default();
        for i in 0..self.guests.len() {
            if self.guests[i].placed {
                self.send_level_event(i);
                self.send_commands_shared(i, &mut shared);
            }
        }
    }

    /// Every guest's level from the operator list and the settings, the first
    /// half of [`Hub::resend_commands`].
    pub fn refresh_permissions(&mut self) {
        for i in 0..self.guests.len() {
            let value = self.default_permission(self.guests[i].uuid);
            let changed = self.guests.update(i, |guest| {
                let changed = guest.permission != value;
                guest.permission = value;
                changed
            });
            if changed && self.guests[i].placed && self.guests[i].participates_online() {
                self.publish_guest(&self.guests[i]);
            }
        }
    }

    /// The names of the root commands the tree `conn`'s player would get
    /// holds (before the mods take any out), in the tree's order.
    pub fn command_names(&self, conn: u32) -> Vec<String> {
        let Some(g) = self.guest(conn) else {
            return Vec::new();
        };
        let packet = self.commands_packet(g.permission);
        packet
            .nodes
            .get(packet.root as usize)
            .map(|root| {
                root.children
                    .iter()
                    .filter_map(|&c| packet.nodes.get(c as usize))
                    .map(|n| n.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether vanilla's command tree has a command of this name.
    pub fn vanilla_command(&self, name: &str) -> bool {
        self.sync.commands.as_ref().is_some_and(|t| t.has(name))
            || (name == "antidupe" && self.provenance_on())
    }

    /// The key [`Hub::set_mod_commands`] last had: the game compares it
    /// with its server mods' each tick.
    pub fn mod_commands_key(&self) -> Option<u64> {
        self.mod_commands.1
    }
    /// Server mods' commands changed: every player gets their tree again.
    #[horizon_mod_api_macros::replaceable]
    pub fn set_mod_commands(&mut self, key: u64, commands: serde_json::Value) {
        if self.store_mod_commands(key, commands) {
            for i in 0..self.guests.len() {
                if self.guests[i].placed {
                    self.send_commands(i);
                }
            }
        }
    }

    /// [`Hub::set_mod_commands`] without sending: true when the tree changed.
    /// The caller sends the trees itself (`native_refresh_commands` first asks
    /// the mods which root commands each player keeps).
    pub fn store_mod_commands(&mut self, key: u64, commands: serde_json::Value) -> bool {
        let changed = self.mod_commands.0 != commands;
        self.mod_commands = (commands, Some(key));
        changed
    }

    /// The command tree a player of this permission level gets.
    fn commands_packet(&self, permission: u8) -> play::Commands {
        match &self.sync.commands {
            Some(tree) => {
                let dedicated = !self.config.integrated;
                let mut extra = super::commands::with_session_tools(&self.mod_commands.0);
                if let Some(sink) = self.provenance() {
                    super::commands::with_provenance_tools(
                        &mut extra,
                        sink.alert_level().max(1),
                        self.quarantine_enabled(),
                    );
                }
                if let Some(level) = self.anticheat_command_level() {
                    super::commands::with_anticheat_tools(&mut extra, level);
                }
                tree.packet_with_features(
                    permission,
                    dedicated,
                    &self.sync.builtin,
                    &extra,
                    &self.sync.features,
                    &self.rule_registry,
                )
            }
            None => play::Commands {
                nodes: vec![play::CommandNode {
                    kind: 0,
                    executable: false,
                    restricted: false,
                    children: Vec::new(),
                    redirect: None,
                    name: String::new(),
                    parser: None,
                    suggestions: None,
                }],
                root: 0,
            },
        }
    }

    /// ServerGamePacketListenerImpl.teleport: move the client and wait for its confirmation.
    pub fn teleport(&mut self, i: usize, position: Option<[f64; 3]>) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        self.teleport_relative(i, position, 0);
    }

    /// `ServerPlayer.teleportTo`'s `resetFlyingTicks`. The floating of the move before the teleport
    /// ends with it too: the moves until the client confirms are dropped, so nothing would end it,
    /// and a teleport far away (`/rtp`) whose confirmation came late was kicked for flying.
    fn reset_flying_ticks(&mut self, i: usize) {
        let ticks = self.ticks;
        self.guests.update(i, |g| {
            g.above_ground_ticks = 0;
            g.client_is_floating = false;
            g.hover_excused = false;
            g.unsent_exempt_until = ticks + super::guest::ARRIVAL_GRACE;
        });
    }

    /// `ServerGamePacketListenerImpl.teleport` alone (a refused or too fast
    /// move, a teleport sent again): the flying ticks go on.
    pub(super) fn resend_teleport(&mut self, i: usize, position: Option<[f64; 3]>) {
        self.teleport_relative(i, position, 0);
    }

    /// A teleport to `position` that keeps the player's motion and look
    /// (`Relative.DELTA` and `Relative.ROTATION`: an End gateway's).
    pub fn teleport_keeping_motion(&mut self, i: usize, position: [f64; 3]) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z, ROTATE_DELTA, X_ROT, Y_ROT};
        let relatives = Y_ROT | X_ROT | DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
        self.teleport_relative(i, Some(position), relatives);
    }

    /// A command's teleport to `position` (`ServerGamePacketListenerImpl.teleport`
    /// with `TeleportCommand.performTeleport`'s relatives): the motion of a
    /// relative axis is kept (`Relative.DELTA_*`, from `Relative.direction`),
    /// an absolute axis is a zero change.
    pub fn teleport_command(&mut self, i: usize, position: [f64; 3], delta: [bool; 3]) {
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
        let mut relatives = 0;
        if delta[0] {
            relatives |= DELTA_X;
        }
        if delta[1] {
            relatives |= DELTA_Y;
        }
        if delta[2] {
            relatives |= DELTA_Z;
        }
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        self.teleport_relative(i, Some(position), relatives);
    }

    /// A rider's own teleport when its vehicle is teleported
    /// (`Entity.teleportSameDimension`'s passenger transition): the position,
    /// the rotation the vehicle turned it by (absolute, as
    /// `ServerPlayer.teleport` sends it), and its motion kept
    /// (`Relative.DELTA`).
    pub fn teleport_rider(&mut self, i: usize, position: [f64; 3]) {
        self.reset_flying_ticks(i);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Teleport);
        use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
        self.teleport_relative(i, Some(position), DELTA_X | DELTA_Y | DELTA_Z);
    }

    /// Relative axes stay put on a teleport without an explicit offset.
    fn teleport_relative(&mut self, i: usize, position: Option<[f64; 3]>, relatives: i32) {
        self.teleport_offset(i, position, relatives, [0.0; 3]);
    }

    /// ClientboundSetDefaultSpawnPositionPacket for the level's respawn data:
    /// the world spawn with the dimension it was set in, wherever the player is.
    pub fn default_spawn(&self, dimension: &str, spawn: [f64; 3], angle: [f32; 2]) -> C {
        C::SetDefaultSpawnPosition(play::SetDefaultSpawnPosition {
            pos: play::GlobalPos {
                dimension: dimension.into(),
                pos: [
                    spawn[0].floor() as i32,
                    spawn[1].floor() as i32,
                    spawn[2].floor() as i32,
                ],
            },
            yaw: angle[0],
            pitch: angle[1],
        })
    }

    /// `Level.isRaining` for the level in place (`dimension`): the level
    /// can have weather (sky light, no ceiling, not the End) and its rain
    /// level at partial tick 1.0 is above 0.2. The raining flag alone
    /// differs during the ~20-80 tick transitions (the level moves
    /// 0.01/tick toward the flag's target), so a joiner is told the rain
    /// by the level, as `PlayerList.sendLevelInfo` tells it.
    fn level_is_raining(&self, world: &World) -> bool {
        level_is_raining(&self.config.dimension, world)
    }

    /// PlayerList.sendLevelInfo; `load_start` false holds back
    /// LEVEL_CHUNKS_LOAD_START for a player who has no position yet
    /// ([`Self::land`] sends it).
    fn send_level_info(&mut self, i: usize, ctx: &TickCtx, load_start: bool) {
        let spawn = ctx.spawn;
        let g = &self.guests[i];
        if self.sync_attachments {
            queue_snapshots(
                &mut self.attachment_snapshots,
                g.uuid,
                [Holder::Level, Holder::Player(g.uuid)],
            );
        }
        g.send(&C::InitializeBorder(super::border::initialize(ctx.border)));
        // A mod's time and weather for the player (`Player#setPlayerTime`, `setPlayerWeather`)
        // are theirs here too, as the level's updates leave them out.
        g.send(&self.time_packet_for(ctx.world, ctx.clock_rate, g.time_override));
        g.send(&self.default_spawn(ctx.spawn_dimension, spawn, ctx.spawn_angle));
        let w = &ctx.world.weather;
        let weather = match g.weather_override {
            Some((rain, thunder)) => Some((rain > 0.0, rain, thunder)),
            None => self.level_is_raining(ctx.world).then_some((
                true,
                w.rain_level.1,
                w.thunder_level.1,
            )),
        };
        if let Some((raining, rain, thunder)) = weather {
            g.send(&C::GameEvent(play::GameEvent {
                event: if raining {
                    game_event::START_RAINING
                } else {
                    game_event::STOP_RAINING
                },
                param: 0.0,
            }));
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::RAIN_LEVEL,
                param: rain,
            }));
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::THUNDER_LEVEL,
                param: thunder,
            }));
        }
        if load_start {
            g.send(&C::GameEvent(play::GameEvent {
                event: game_event::LEVEL_CHUNKS_LOAD_START,
                param: 0.0,
            }));
        }
        // TickRateManager.updateJoiningPlayer.
        g.send(&ticking_state(ctx.tick_rate, ctx.tick_frozen));
        g.send(&C::TickingStep(play::TickingStep {
            steps: ctx.tick_steps.remaining,
        }));
    }

    /// ServerClockManager.createFullSyncPacket: every clock. Horizon keeps the
    /// overworld clock (the day time); the End's clock runs with the game
    /// time. Clocks do not advance without the advance_time rule.
    pub(in crate::lan) fn time_packet(&self, world: &World, rate: f32) -> C {
        self.time_packet_for(world, rate, None)
    }
    /// [`Self::time_packet`] for a player a mod gave a time of their own (`Guest::time_override`):
    /// the clock their level follows reads `ticks` more than the level's (`relative`) or stands
    /// at `ticks` with no rate.
    pub(in crate::lan) fn time_packet_for(
        &self,
        world: &World,
        rate: f32,
        time: Option<(i64, bool)>,
    ) -> C {
        let overworld = self
            .sync
            .id("minecraft:world_clock", "minecraft:overworld")
            .unwrap_or(0);
        let level_clock = self.level_clock.as_ref().and_then(|(name, rate, partial)| {
            Some((
                self.sync.id("minecraft:world_clock", name)?,
                *rate,
                *partial,
            ))
        });
        let mut clocks: Vec<_> = self
            .clock_ids
            .iter()
            .map(|&id| {
                if let Some(&(total_ticks, partial_tick, clock_rate)) = self
                    .sync
                    .dynamic
                    .name("minecraft:world_clock", id)
                    .and_then(|name| self.clocks.get(name))
                {
                    play::ClockState {
                        clock: id,
                        total_ticks,
                        partial_tick,
                        rate: clock_rate,
                    }
                } else if id == overworld {
                    play::ClockState {
                        clock: id,
                        total_ticks: self.overworld_day.unwrap_or(world.day_time),
                        partial_tick: self.overworld_partial,
                        rate,
                    }
                } else if let Some((_, level_rate, level_partial)) =
                    level_clock.filter(|(clock, _, _)| *clock == id)
                {
                    play::ClockState {
                        clock: id,
                        total_ticks: world.day_time,
                        partial_tick: level_partial,
                        rate: level_rate,
                    }
                } else {
                    play::ClockState {
                        clock: id,
                        total_ticks: world.end_clock,
                        partial_tick: self.end_partial,
                        rate: if rate > 0.0 { 1.0 } else { 0.0 },
                    }
                }
            })
            .collect();
        // `Player#setPlayerTime`: the clock this player's level follows is the mod's.
        if let Some((ticks, relative)) = time {
            let visible = level_clock.map_or(overworld, |(clock, _, _)| clock);
            if let Some(clock) = clocks.iter_mut().find(|c| c.clock == visible) {
                if relative {
                    clock.total_ticks = clock.total_ticks.wrapping_add(ticks);
                } else {
                    clock.total_ticks = ticks;
                    clock.rate = 0.0;
                }
            }
        }
        C::SetTime(play::SetTime {
            game_time: world.game_time,
            clocks,
        })
    }

    /// ServerPlayer.initInventoryMenu / sendAllDataToRemote for the inventory menu.
    /// ClientboundPlaceGhostRecipePacket: the recipe `id` faded into the
    /// guest's menu `container`, whose items were missing.
    pub fn send_ghost_recipe(&mut self, conn: u32, container: i32, id: &str) {
        let Some(display) = self.sync.advancements.ghost_display(id, &self.sync) else {
            return;
        };
        self.send_to(
            conn,
            &C::PlaceGhostRecipe(horizon_protocol::packets::recipes::PlaceGhostRecipe {
                container,
                display,
            }),
        );
    }
    pub fn send_inventory(&mut self, i: usize) {
        let items: Vec<Option<ItemStack>> = (0..46).map(|s| self.guests[i].menu_slot(s)).collect();
        let net: Vec<_> = items.iter().map(|s| self.stack(s)).collect();
        let carried = self.guests[i].carried.clone();
        let carried_net = self.stack(&carried);
        self.guests.update(i, |g| {
            g.menu_state = (g.menu_state + 1) & 0x7FFF;
            g.send(&C::ContainerSetContent(play::ContainerSetContent {
                container: 0,
                state: g.menu_state,
                items: net,
                carried: carried_net,
            }));
            g.menu_sent = items;
            // `broadcastFullState` also tells the carried stack.
            g.sent_carried = Some(carried);
            g.sent_selected = g.selected;
        })
    }

    // ---- per tick ------------------------------------------------------

    /// A whole tick with one level: the network, the level, then the
    /// players' latencies.
    pub fn tick(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        let mut events = self.poll(ctx);
        events.extend(self.drain_packets(ctx));
        // A caller that consumes raw events must resume the inbox before
        // running level/maintenance work. Game uses the split methods.
        if !self.packets_paused() {
            events.extend(self.tick_level(ctx));
            self.end_tick();
        }
        events
    }

    /// The network since the last tick, once per server tick before any
    /// level ticks: joins (into the level in place), leaves, and each guest's
    /// packets queued for its own level's pass.
    pub fn poll(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        self.ticks += 1;
        // A player back from a region: a region's own hub is told in `copy_region_settings`.
        self.tell_missed_distances();
        self.end_refreshes();
        if !self.pending_logouts.is_empty() {
            self.pending_logouts
                .retain(|_, guard| guard.strong_count() != 0);
        }
        self.anticheat_tick(ctx.tick_rate);
        let mut events = self.begin_payload_poll();
        self.finish_fake_kicks(&mut events);
        self.expire_arrivals(&mut events);
        let mut credits = Vec::new();
        // The events held over come first, then this tick's: read in turn, not gathered into one more Vec.
        let held_over = std::mem::take(&mut self.replay);
        let received = self.lan.poll();
        for (event, credit) in held_over
            .into_iter()
            .chain(received.into_iter().map(|receipt| receipt.into_parts()))
        {
            let for_away = match &event {
                NetEvent::Packet(conn, ..)
                | NetEvent::Left(conn, _)
                | NetEvent::Kicked { conn, .. } => self.away.contains(conn),
                NetEvent::RawPayload(delivery) => {
                    delivery.conn.is_some_and(|conn| self.away.contains(&conn))
                }
                // A duplicate login is the server's: it kicks the player here, or asks the region that holds
                // them (`away_duplicates`).
                NetEvent::Duplicate(_) | NetEvent::Joined(_) => false,
            };
            // Only an event of a connection is for an away player.
            if for_away && let Some(conn) = event_conn(&event) {
                self.away_inbox.push(conn, (event, credit));
                continue;
            }
            self.handle_net_event(event, credit, ctx, &mut events, &mut credits);
        }
        self.keep_connections_alive();
        // The event only releases the credits: with none to release there is nothing to send.
        if !credits.is_empty() {
            events.push(HostEvent::InputCredits(credits));
        }
        events
    }

    /// keepConnectionAlive's timeout: close a kicked client still unread a second later,
    /// and kick a silent connection. The singleplayer owner answers no keep-alives, so
    /// it reads its kick reason instead. Shared by the server's hub and a region's.
    fn keep_connections_alive(&mut self) {
        // A region's poll runs once per own tick; its `ticks` can jump with the server's copy,
        // so it checks every poll instead of gating on a coordinator counter it does not advance.
        if !self.region_shell && !self.ticks.is_multiple_of(20) {
            return;
        }
        for g in &self.guests {
            if g.participates_online()
                && !g.left_reason.is_empty()
                && self.singleplayer_owner != Some(g.uuid)
                && g.sender.timed_out()
            {
                g.sender.close();
            }
        }
        let silent: Vec<u32> = self
            .guests
            .iter()
            // keepConnectionAlive never times out the singleplayer owner (`!isSingleplayerOwner()`).
            .filter(|g| {
                g.participates_online()
                    && g.left_reason.is_empty()
                    && self.singleplayer_owner != Some(g.uuid)
                    && g.sender.timed_out()
            })
            .map(|g| g.conn)
            .collect();
        for conn in silent {
            self.kick(conn, translatable("disconnect.timeout", &[]));
        }
    }

    /// One network event for a player of this hub (or a join): the body of [`Hub::poll`], shared with the hub of a
    /// region ([`Hub::poll_region`]), whose players' connections are its own.
    fn handle_net_event(
        &mut self,
        event: NetEvent,
        credit: crate::net::ingress::ReceiveLease<NetEvent>,
        ctx: &mut TickCtx,
        events: &mut Vec<HostEvent>,
        credits: &mut Vec<crate::net::ingress::ReceiveLease<NetEvent>>,
    ) {
        match event {
            NetEvent::RawPayload(delivery) => {
                self.poll_raw_payload(delivery, credit, events, credits);
            }
            NetEvent::Joined(j) => {
                credits.push(credit);
                // The uuid index says at once that no row of this uuid exists (the usual join): the scan
                // over every guest ran once per join.
                while let Some(i) = self
                    .guests
                    .find_index_by_uuid(j.uuid, |g| !g.participates_online())
                {
                    let reason = if self.guests[i].is_virtual_operator() {
                        let reason = format!(
                            "displaced by joining player {} ({})",
                            j.name,
                            horizon_protocol::crypto::uuid_string(j.uuid)
                        );
                        log::warn!("[vop] despawned: {reason}");
                        reason
                    } else {
                        String::new()
                    };
                    let guest = self.remove_guest(i, &reason);
                    events.push(self.leave_event(guest));
                }
                // A joining real player whose username matches an active virtual operator
                // (case-insensitively) also displaces the virtual operator cleanly so the real
                // player is never kicked, hijacked, or shadowed by a duplicate name.
                loop {
                    let Some(i) = self.guests.name_indexes(&j.name).find(|&i| {
                        let g = &self.guests[i];
                        g.is_virtual_operator() && g.name.eq_ignore_ascii_case(&j.name)
                    }) else {
                        break;
                    };
                    let reason = format!(
                        "displaced by joining player {} ({})",
                        j.name,
                        horizon_protocol::crypto::uuid_string(j.uuid)
                    );
                    log::warn!("[vop] despawned: {reason}");
                    let guest = self.remove_guest(i, &reason);
                    events.push(self.leave_event(guest));
                }
                // An older participating guest with this profile does not
                // survive the new login either (vanilla's duplicate-login
                // takeover): `try_admit`'s kick is only queued while the
                // profile holds its place, and the old connection's Left
                // can be lost with it, so without this the two rows would
                // load and save the same player as ghosts of each other.
                while let Some(i) = self
                    .guests
                    .find_index_by_uuid(j.uuid, |g| g.conn != j.conn && g.participates_online())
                {
                    let conn = self.guests[i].conn;
                    let reason = translatable("multiplayer.disconnect.duplicate_login", &[]);
                    let text = self.english(&reason);
                    let queued = self.pending_kicks.len();
                    self.kick(conn, reason);
                    // The kick is published before the leave that ends
                    // the connection (its documented order), not at the
                    // next poll's drain.
                    events.extend(self.pending_kicks.drain(queued..));
                    let guest = self.remove_guest(i, &text);
                    events.push(self.leave_event(guest));
                }
                let conn = self.admit(*j, ctx);
                events.push(HostEvent::Joined(conn));
            }
            NetEvent::Kicked {
                conn,
                player,
                name,
                reason,
            } => {
                credits.push(credit);
                // Once only, as `Hub::kick`: a guest already disconnecting
                // (its kick already queued) is not kicked again.
                if !self
                    .guests
                    .iter()
                    .any(|g| g.conn == conn && g.disconnect_pending)
                {
                    events.push(HostEvent::Kicked {
                        conn,
                        player,
                        name,
                        reason,
                    });
                }
            }
            NetEvent::Left(conn, reason) => {
                credits.push(credit);
                if let Some(i) = self.guests.connection_index(conn) {
                    let g = self.remove_guest(i, &reason);
                    events.push(self.leave_event(g));
                }
            }
            NetEvent::Packet(conn, packet, bytes) => {
                if self.guest(conn).is_none()
                    && matches!(
                        &*packet,
                        S::Chat(_) | S::ChatCommand(_) | S::ChatCommandSigned(_)
                    )
                {
                    log::warn!(
                        "dropped a chat or command packet from connection {conn}: no player in the server hub"
                    );
                }
                self.update_guest(conn, |g| {
                    g.sender.undrained.taken(bytes);
                    if g.left_reason.is_empty() {
                        g.inbox.push_back(InboxItem::Packet(*packet, Some(credit)));
                    }
                });
            }
            NetEvent::Duplicate(uuid) => {
                credits.push(credit);
                let conns: Vec<u32> = self
                    .guests
                    .iter()
                    .filter(|g| g.uuid == uuid && g.participates_online())
                    .map(|g| g.conn)
                    .collect();
                for conn in conns {
                    self.kick(
                        conn,
                        translatable("multiplayer.disconnect.duplicate_login", &[]),
                    );
                }
                // The player is away in a region: the server's game asks it to kick them (a task that follows the
                // player), and the new login waits for the leave as it does here.
                if self.remote_roster().iter().any(|e| e.uuid == uuid) {
                    self.away_duplicates.push(uuid);
                }
            }
        }
    }

    /// Keeps server-answer packets in a frozen player's inbox (teleport, chunk batch,
    /// loaded, keep-alive, ping, tick end, client information) and drops the rest.
    /// Chat messages and signed commands are dropped, but their last-seen messages
    /// are taken first (`unpackAndApplyLastSeen`). Chat acknowledgements are handled
    /// here in arrival order: the client counts them as acknowledged, and its next
    /// message after the freeze would not validate otherwise.
    pub(crate) fn keep_acknowledgements(&mut self, i: usize, events: &mut Vec<HostEvent>) {
        let inbox = self.guests.update(i, |g| std::mem::take(&mut g.inbox));
        let mut credits = Vec::new();
        let mut inbox = inbox.into_iter();
        while let Some(entry) = inbox.next() {
            let (packet, credit) = match entry {
                InboxItem::Packet(packet, credit) => (packet, credit),
                InboxItem::Kept(packet, credit) => {
                    self.guests
                        .update(i, |g| g.inbox.push_back(InboxItem::Kept(packet, credit)));
                    continue;
                }
                entry @ InboxItem::Raw(..) => {
                    // Never filter or acknowledge past a raw callback boundary.
                    self.guests.update(i, |g| {
                        g.inbox.push_back(entry);
                        g.inbox.extend(inbox);
                    });
                    break;
                }
            };
            match &packet {
                S::Chat(c) => {
                    self.apply_last_seen(i, &c.last_seen, events);
                }
                S::ChatCommandSigned(c) => {
                    self.apply_last_seen(i, &c.last_seen, events);
                }
                S::ChatAck(c) => self.chat_ack(i, c.offset, events),
                // A column whose reference the client could not use is queued again.
                S::CustomPayload(p) if p.channel == horizon_protocol::chunk_ref::CHANNEL => {
                    self.chunk_miss(i, &p.data);
                }
                S::CustomPayload(p)
                    if p.channel == horizon_protocol::player_displacement::CHANNEL =>
                {
                    self.guests
                        .update(i, |g| g.acknowledge_player_displacement(&p.data));
                }
                S::AcceptTeleportation(_)
                | S::PlayerLoaded(_)
                | S::ChunkBatchReceived(_)
                | S::ClientInformation(_)
                | S::ClientTickEnd(_)
                | S::DebugSubscriptionRequest(_)
                | S::KeepAlive(_)
                | S::PingRequest(_)
                | S::Pong(_) => {
                    self.guests
                        .update(i, |g| g.inbox.push_back(InboxItem::Kept(packet, credit)));
                    continue;
                }
                _ => {}
            }
            credits.extend(credit);
        }
        events.push(HostEvent::InputCredits(credits));
    }

    /// The level in place's part of the tick (`ServerLevel.tick`'s chunk
    /// map and the connections of the players in it): the chunks, block
    /// changes, containers and entities they see. Player packets are drained
    /// earlier (`drain_packets`) so scheduled ticks see what they placed.
    pub fn tick_level(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        let events = Vec::new();
        if !self.guests.simulation_iter().any(|g| self.watches(g)) {
            // ServerTickRateManager broadcasts a change to the players there
            // are; one who joins later is sent the state as it is then
            // (`updateJoiningPlayer`).
            if !self
                .guests
                .iter()
                .any(|g| g.placed && g.participates_online())
            {
                self.ticking = (ctx.tick_rate, ctx.tick_frozen);
                self.stepping = ctx.tick_steps.revision;
            }
            if self.viewed_pass(ctx) {
                return events;
            }
            // ChunkMap.addEntity pairs a joining entity with the players there are; with none,
            // a later viewer pairs it from its state then, so nothing is kept for one.
            self.fresh_joined.remove(&self.config.dimension);
            if let Some(level) = self.entities.get_mut(&self.config.dimension) {
                level.trim();
            }
            if !self
                .guests
                .iter()
                .any(|g| g.participates_online() && g.dimension == self.config.dimension)
            {
                let _ = ctx.world.block_log.take();
                let _ = ctx.world.light_log.take();
                if let Some(far) = self.far.as_mut() {
                    far.forget_level();
                }
                ctx.world.bulk_log.clear();
            }
            return events;
        }
        if ctx.world.block_log.is_none() {
            ctx.world.block_log = Some(Vec::new());
        }
        if ctx.world.light_log.is_none() {
            ctx.world.light_log = Some(Default::default());
        }
        crate::spans::time("lan_sync_world", || self.sync_world(ctx));
        crate::spans::time("lan_chunks", || self.update_chunks(ctx));
        crate::spans::time("lan_viewed_levels", || self.send_viewed(ctx));
        crate::spans::time("lan_block_changes", || {
            self.broadcast_light_changes(ctx.world);
            self.broadcast_block_changes(ctx.world);
        });
        self.send_acknowledgements(ctx.world);
        crate::spans::time("lan_containers", || self.sync_containers(ctx.world));
        self.node_sight_dirty |= self.sync_shared_names();
        self.sync_tab_lists();
        crate::spans::time("lan_track_entities", || self.track_entities(ctx));
        crate::spans::time("lan_player_state", || {
            for i in 0..self.guests.len() {
                if self.here(&self.guests[i]) {
                    self.sync_player_state(i);
                    self.sync_effects(i);
                }
            }
        });
        events
    }

    /// Where this hub's players stand, health and game mode included, in the shared roster: what the other hubs read
    /// of them (a command's target, a native mod's far players). The server's hub at its tick's end, a region's
    /// at the end of its own tick.
    pub fn publish_places(&self) {
        let places: Vec<_> = self
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .map(|g| {
                (
                    g.conn,
                    super::RosterPlace {
                        dimension: g.dimension,
                        position: g.position,
                        eye_height: g.eye_height(),
                        rotation: [g.yaw, g.pitch],
                        health: g.health,
                        game_mode: g.game_mode,
                        won_game: g.won_game,
                        seen_credits: g.seen_credits,
                    },
                )
            })
            .collect();
        self.lan.shared.roster_set_places(&places);
    }

    /// After every level: `PlayerList.tick`.
    pub fn end_tick(&mut self) {
        self.maintain_chunk_caches();
        self.publish_places();
        // Players placed since the roster last saw them, and every 601 ticks all, with their current entries.
        let every_601 = self.ticks.is_multiple_of(601);
        if every_601
            || self
                .guests
                .iter()
                .any(|g| g.placed && g.participates_online() && !self.lan.shared.roster_has(g.conn))
        {
            self.publish_roster();
        }
        // Also where no level was ticked (`tick_level` had no one to send one to).
        self.sync_tab_lists();
        // PlayerList.tick: UPDATE_LATENCY once `++sendAllPlayerInfoIn > 600`,
        // so on the 601st tick, then every 601. On every other tick the list of latencies is not
        // gathered (a read of every guest's row, for a list that would be dropped unread).
        if !every_601 {
            return;
        }
        let latencies: Vec<_> = self
            .guests
            .iter()
            .filter(|g| g.participates_online())
            .map(|g| (g.uuid, g.latency.load(Ordering::Relaxed)))
            // And of the players a region holds: no region's hub ends a server tick.
            .chain(
                self.roster_others_list()
                    .iter()
                    .map(|e| (e.uuid, e.latency.load(Ordering::Relaxed))),
            )
            .collect();
        if !latencies.is_empty() {
            let entries = latencies
                .iter()
                .map(|(uuid, latency)| play::PlayerInfo {
                    uuid: *uuid,
                    latency: Some(*latency),
                    ..Default::default()
                })
                .collect();
            self.broadcast_tab(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 16,
                entries,
            }));
        }
    }

    /// The starts and stops of tracking the guests had since the last call
    /// are kept in `native_tracking`.
    pub fn collect_tracking(&mut self) {
        // Only the guests that have events are edited: the rest have nothing to take, and an edit
        // of each of thousands of players a tick costs more than the scan.
        self.guests.update_where(
            |g| g.tracker.has_events(),
            |g| {
                take_tracking(
                    g,
                    &mut self.native_tracking,
                    &mut self.attachment_snapshots,
                    self.sync_attachments,
                );
            },
        );
    }

    pub fn player_logout_pending(&self, uuid: u128) -> bool {
        self.pending_logouts
            .get(&uuid)
            .is_some_and(|guard| guard.strong_count() != 0)
    }

    pub fn player_logout_save_failed(&self, uuid: u128) -> bool {
        self.failed_logout_saves.contains(&uuid)
    }

    pub fn record_player_logout_save(&mut self, uuid: u128, saved: bool) {
        if saved {
            self.failed_logout_saves.remove(&uuid);
        } else {
            self.failed_logout_saves.insert(uuid);
        }
    }

    /// An offline reader must wait until every queued logout for this player finishes saving.
    pub fn hold_player_logout(&mut self, uuid: u128) -> Arc<()> {
        let guard = self.pending_logouts.entry(uuid).or_default();
        guard.upgrade().unwrap_or_else(|| {
            let pending = Arc::new(());
            *guard = Arc::downgrade(&pending);
            pending
        })
    }

    /// The event owns the guard even if the game drops the event without handling it.
    pub fn leave_event(&mut self, mut guest: Guest) -> HostEvent {
        if guest.participates_online() {
            guest.logout_guard = Some(self.hold_player_logout(guest.uuid));
        }
        HostEvent::Left(Box::new(guest))
    }

    pub(super) fn remove_guest(&mut self, i: usize, reason: &str) -> Guest {
        let mut g = self.guests.remove(i);
        // The connection's debug subscriptions die with it, as
        // `ServerDebugSubscribers.tick` prunes a gone player's entries.
        g.debug_subscriptions.clear();
        self.lan.shared.roster_set_debug_subscriptions(g.conn, &[]);
        self.lan.shared.terrain.remove_player(g.conn);
        super::chunk_watch::unwatch_all(&mut self.chunk_watches, &mut g);
        if let Some(window) = g
            .menu
            .as_ref()
            .filter(|m| m.slots == super::menu::Slots::Native)
            .map(|m| m.window)
        {
            self.native_menu_events
                .push(super::menu::NativeMenuEvent::closed(&mut g, window));
        }
        // A held player a proxy dropped keeps, in the log, how its connection really ended
        // (an unreadable packet, a reset): the drop says only that it was dropped.
        if g.held
            && !g.placed
            && !reason.is_empty()
            && !g.left_reason.is_empty()
            && g.left_reason != reason
        {
            g.left_reason = format!("{} (the connection ended: {reason})", g.left_reason);
        }
        if g.left_reason.is_empty() {
            g.left_reason = reason.to_owned();
        }
        if std::env::var_os("HORIZON_NET_DEBUG").is_some() {
            log::info!("[lan] {} left: {reason}", g.name);
        }
        // Hidden virtual operators were never announced to real players, never entered the
        // roster, and never had an entity or anticheat record: do not broadcast PlayerInfoRemove,
        // RemoveEntities, or "left the game" chat when they are kicked or displaced.
        if g.is_virtual_operator() {
            return g;
        }
        if let Some(ac) = self.anticheat.as_deref_mut() {
            // The same player already in again (a second login took over): it goes on with the
            // lower of the two credits; otherwise the credit waits for a reconnect.
            if let Some(j) = self.guests.uuid_index(g.uuid) {
                let lag =
                    super::prediction::LagCredit::of(g.replay.as_deref(), g.record.as_deref());
                self.guests.update(j, |o| {
                    super::prediction::LagCredit::at_most(o, lag, self.ticks)
                });
            } else {
                ac.keep_lag_credit(&g, self.ticks);
            }
            // `/anticheat alerts off` is for the session.
            ac.set_alerts_for(g.uuid, true);
        }
        if !g.placed {
            return g;
        }
        // `PlayerList.remove`: the entities it tracked stop (`removePairing`).
        g.tracker.clear();
        take_tracking(
            &mut g,
            &mut self.native_tracking,
            &mut self.attachment_snapshots,
            self.sync_attachments,
        );
        self.player_gone(g.conn, g.uuid, g.entity_id, &g.name, g.quiet_leave);
        g
    }

    /// The watchdog let this region hub's region go: every player is disconnected with `reason` and taken out
    /// without a leave event, so nothing of theirs is saved (their files stay as the last save left them). The
    /// other hubs' players see them go. How many there were.
    pub fn drop_all_unsaved(&mut self, reason: &Tag) -> usize {
        let n = self.guests.len();
        while !self.guests.is_empty() {
            let i = self.guests.len() - 1;
            self.guests
                .update(i, |g| g.sender.disconnect(reason.clone()));
            let _ = self.remove_guest(i, "its region was let go");
        }
        n
    }

    /// The players of a region the watchdog let go while its thread still held them (a hang): `(connection,
    /// uuid, entity id, name, sender)`. Each is disconnected with `reason`, and every other player sees them go;
    /// nothing of theirs is saved.
    pub fn drop_away_players(
        &mut self,
        gone: Vec<(u32, u128, i32, String, super::PlayerSender)>,
        reason: &Tag,
    ) {
        for (conn, uuid, entity_id, name, sender) in gone {
            sender.disconnect(reason.clone());
            self.player_gone(conn, uuid, entity_id, &name, false);
        }
    }

    /// Takes the frozen player `uuid` out of the world because a proxy moved it to another
    /// server, for the hand-over `id`: the others see it go (its entity and its player-list
    /// entry), but nothing is saved (the other server has the player now) and, unless
    /// `announce`, the "left the game" line is not sent. The game is told it left, marked
    /// released, so it saves nothing.
    ///
    /// Refused when the player is not in that hand-over: another one, or none because the
    /// freeze ran out (the player has played on since, and the record the other server has is
    /// older), or a player who died while frozen.
    pub fn release_moved(
        &mut self,
        uuid: u128,
        id: u128,
        announce: bool,
    ) -> Result<(), &'static str> {
        let i = self.handover_of(uuid, id)?;
        self.guests.update(i, |g| {
            g.quiet_leave = !announce;
            g.left_reason = "moved to another server".to_owned();
            g.sender
                .disconnect(translatable("multiplayer.disconnect.generic", &[]));
        });
        let mut gone = self.remove_guest(i, "moved to another server");
        gone.released = true;
        gone.handover = None;
        let left = self.leave_event(gone);
        self.pending_kicks.push(left);
        Ok(())
    }

    /// The guest index of the player `uuid` while it is frozen for the hand-over `id`.
    pub fn handover_of(&self, uuid: u128, id: u128) -> Result<usize, &'static str> {
        let Some(i) = self.guests.uuid_index(uuid) else {
            return Err("that player is not connected to this server");
        };
        let g = &self.guests[i];
        match &g.handover {
            _ if g.dead => Err("that player died during the hand-over"),
            None => Err("that player is not in a hand-over (or its freeze ran out)"),
            Some(h) if h.id != id => Err("that is not the player's current hand-over"),
            Some(_) => Ok(i),
        }
    }

    /// `ServerTickRateManager.updateStepTicks` / `updateStateToClients`:
    /// send clock changes before the block events caused by their ticks.
    pub fn sync_ticking(&mut self, rate: f32, frozen: bool, steps: crate::clock::StepState) {
        if (rate, frozen) != self.ticking {
            self.ticking = (rate, frozen);
            self.broadcast(&ticking_state(rate, frozen));
        }
        // ServerTickRateManager.updateStepTicks: a step started or stopped.
        if steps.revision != self.stepping {
            self.stepping = steps.revision;
            self.broadcast(&C::TickingStep(play::TickingStep {
                steps: steps.requested,
            }));
        }
    }

    /// Time and weather (ServerLevel.tickTime / advanceWeatherCycle broadcasts).
    fn sync_world(&mut self, ctx: &TickCtx) {
        let world = &*ctx.world;
        // MinecraftServer.tickServer: the game time every 20 ticks
        // (forceGameTimeSynchronization, no clocks).
        if self.ticks.is_multiple_of(20) {
            self.broadcast_level(&C::SetTime(play::SetTime {
                game_time: world.game_time,
                clocks: Vec::new(),
            }));
        }
        // ServerClockManager.modifyClock: a day that jumped (`time set`, `time
        // add`) or a new rate updates the overworld clock. A command mutation
        // (a new `clock_revision` this level has not published) is told whole
        // at once, partial reset included, even inside the step; the threshold
        // blocks below then stand down.
        let (day, rate) = (self.overworld_day.unwrap_or(world.day_time), ctx.clock_rate);
        let step = i64::from(rate.ceil() as i32).max(1);
        let revision = self.clock_revision;
        let dirty = revision != self.clock_revision_told;
        if dirty {
            self.broadcast_clock(world, rate, &self.time_packet(world, rate));
        } else if self.last_clock != i64::MIN
            && ((day - self.last_clock).abs() > step || rate != self.last_rate)
        {
            let overworld = self
                .sync
                .id("minecraft:world_clock", "minecraft:overworld")
                .unwrap_or(0);
            self.broadcast_clock(
                world,
                rate,
                &C::SetTime(play::SetTime {
                    game_time: world.game_time,
                    clocks: vec![play::ClockState {
                        clock: overworld,
                        total_ticks: day,
                        partial_tick: self.overworld_partial,
                        rate,
                    }],
                }),
            );
        }
        self.last_clock = day;
        self.last_rate = rate;
        // The same for the clock the level follows when it is not the Overworld's: a jump
        // (`time set` in the level) or a new rate reaches its players at once.
        match self.level_clock.clone() {
            Some((name, level_rate, level_partial)) => {
                let total = world.day_time;
                let (last_total, last_rate) = self.last_level_clock;
                let step = i64::from(level_rate.ceil() as i32).max(1);
                if !dirty
                    && last_total != i64::MIN
                    && ((total - last_total).abs() > step || level_rate != last_rate)
                    && let Some(clock) = self.sync.id("minecraft:world_clock", &name)
                {
                    self.broadcast_clock(
                        world,
                        rate,
                        &C::SetTime(play::SetTime {
                            game_time: world.game_time,
                            clocks: vec![play::ClockState {
                                clock,
                                total_ticks: total,
                                partial_tick: level_partial,
                                rate: level_rate,
                            }],
                        }),
                    );
                }
                self.last_level_clock = (total, level_rate);
            }
            None => self.last_level_clock = (i64::MIN, 0.0),
        }
        self.clock_revision_told = revision;
        self.sync_ticking(ctx.tick_rate, ctx.tick_frozen, ctx.tick_steps);
        let w = &world.weather;
        let (raining, rain, thunder) = self.weather;
        if w.raining != raining {
            self.broadcast_weather(&C::GameEvent(play::GameEvent {
                event: if w.raining {
                    game_event::START_RAINING
                } else {
                    game_event::STOP_RAINING
                },
                param: 0.0,
            }));
        }
        if (w.rain_level.1 - rain).abs() > f32::EPSILON {
            self.broadcast_weather(&C::GameEvent(play::GameEvent {
                event: game_event::RAIN_LEVEL,
                param: w.rain_level.1,
            }));
        }
        if (w.thunder_level.1 - thunder).abs() > f32::EPSILON {
            self.broadcast_weather(&C::GameEvent(play::GameEvent {
                event: game_event::THUNDER_LEVEL,
                param: w.thunder_level.1,
            }));
        }
        self.weather = (w.raining, w.rain_level.1, w.thunder_level.1);
    }

    // ---- chunks --------------------------------------------------------

    /// Every player's chunks here: their views, then the next batch of each
    /// (PlayerChunkSender.sendNextChunks). The batches are chosen first, the
    /// columns in them encoded once each, their new sections and their light
    /// on the warm-up threads too (`ChunkEncoder::warm`, `bodies_with`), then
    /// sent: nothing changes the level in between, and each player's packets
    /// keep their order. The far ring's chunks the level doesn't hold go as
    /// the save's readers made them.
    fn update_chunks(&mut self, ctx: &TickCtx) {
        self.update_chunks_in(&*ctx.world, ctx.streaming);
    }

    /// Whether the region of an away player handles a packet of theirs on its own thread: all of them. A native
    /// mod's hook for it runs there too, on the region that holds the player (docs/hosting.md, "Native mods with
    /// regions on"). A command is the region's: it runs there, and what it works on elsewhere is sent to the game
    /// that holds it (game/administration/commands/region_scatter.rs). A difficulty change is the region's: it
    /// changes its copy and tells the global tick, which every other region reads (global_tick.rs). So is a
    /// spectator's teleport: a player in another region or level is found in the shared roster, and the spectator
    /// is handed to where they stand. Chat is the region's: the line goes to its own players at once, and to the
    /// others through the server's thread ([`chat::RegionChat`]); the word list behind `text_allowed`
    /// is the server's one ([`SharedChatGuard`]).
    pub fn region_handles(&self, _p: &S) -> bool {
        true
    }

    /// Whether the region of an away player handles one of their held network events: a packet
    /// ([`Hub::region_handles`]), their kick or leave, or a payload of theirs.
    pub fn region_handles_event(&self, event: &NetEvent) -> bool {
        match event {
            NetEvent::Packet(_, p, _) => self.region_handles(p),
            NetEvent::Kicked { .. } | NetEvent::Left(..) => true,
            NetEvent::RawPayload(delivery) => delivery.conn.is_some(),
            NetEvent::Duplicate(_) | NetEvent::Joined(_) => false,
        }
    }

    /// The region's own network: the events the server's hub held for its players ([`AwayInbox`]), taken at the
    /// region's own tick, in order for each player, up to the first one the server's thread has to see (a
    /// command): that one and every later event of its connection wait for it. A join never comes this way (the
    /// server's thread admits a player, and hands them to the region that owns where they stand); a leave does,
    /// and is the region's: it saves the player and tells the others (the list, the entity, the line).
    pub fn poll_region(&mut self, ctx: &mut TickCtx) -> Vec<HostEvent> {
        self.end_refreshes();
        let mine: Vec<u32> = self.guests.iter().map(|g| g.conn).collect();
        let inbox = Arc::clone(&self.away_inbox);
        let taken = inbox.take_for(&mine, |e| self.region_handles_event(e));
        self.replay.extend(taken);
        let mut events = self.begin_payload_poll();
        let mut credits = Vec::new();
        for (event, credit) in std::mem::take(&mut self.replay) {
            self.handle_net_event(event, credit, ctx, &mut events, &mut credits);
        }
        self.keep_connections_alive();
        // The event only releases the credits: with none to release there is nothing to send.
        if !credits.is_empty() {
            events.push(HostEvent::InputCredits(credits));
        }
        events
    }

    /// Away connections the server's hub holds a guest for after all (the guest came back by a hand-off that
    /// did not name them): they are the server's again.
    pub fn release_unowned_away(&mut self, owned: &crate::fast_hash::FxHashSet<u32>) {
        let home: Vec<u32> = self
            .away
            .iter()
            .copied()
            .filter(|c| !owned.contains(c) && self.guest(*c).is_some())
            .collect();
        if !home.is_empty() {
            self.release_away_conns(&home);
        }
    }

    /// Some of the players are back: what waited for them is for the next poll, the others stay away.
    pub fn release_away_conns(&mut self, conns: &[u32]) {
        for c in conns {
            self.away.remove(c);
            // What the server sent their client of the scoreboard while another game held them.
            if self.guest(*c).is_some()
                && let Some(view) = self.lan.shared.roster_return_scoreboard(*c)
            {
                self.guests.update_connection(*c, |g| g.scoreboard = view);
            }
        }
        let mine = self.away_inbox.take_all(conns);
        self.replay.extend(mine);
    }

    /// The players are back: what waited for them is for the next poll.
    pub fn release_away(&mut self) {
        let conns: Vec<u32> = self.away.drain().collect();
        let mine = self.away_inbox.take_all(&conns);
        self.replay.extend(mine);
    }

    fn update_chunks_in(&mut self, world: &World, streaming: Option<&crate::streaming::Streaming>) {
        self.prepare_terrain_pass();
        if let Some(far) = self.far.as_mut() {
            far.poll();
        }
        let watching = self.chunk_watches.recording();
        let mut batches = Vec::new();
        let terrain_active = self.terrain_active();
        for i in 0..self.guests.len() {
            if self.watches(&self.guests[i]) && !self.guests[i].credits_pending {
                let moved =
                    terrain_active && self.guests[i].center != Some(self.guests[i].view_chunk());
                self.update_view(i, watching);
                if moved || terrain_active && self.ticks <= self.guests[i].placed_at + 1 {
                    self.warm_first_terrain(i, world, streaming);
                }
                if let Some(batch) = self.next_batch(i, world, streaming) {
                    batches.push((i, batch));
                }
            }
        }
        // Encoded sections and heightmaps are kept across sends only while two players' views
        // overlap: one receiver, or players far apart, would only fill RAM with them. Update
        // before the empty-batch return so that the original rule's departing guest releases
        // the multiplayer cache even if the remaining player stands still.
        self.update_retention();
        if batches.is_empty() {
            return;
        }
        // Each column once, however many players it goes to, with the
        // number of batches that take it.
        let mut columns = Columns::default();
        let mut far_bodies = crate::fast_hash::FxHashMap::default();
        let mut protected = terrain::Bodies::default();
        let protos = |x, z| streaming.and_then(|s| s.proto_sections(x, z));
        // Columns a client that keeps chunks is sent in full: their hashes are wanted.
        let mut hashed = crate::fast_hash::FxHashSet::default();
        // Of those, the ones a returning client is sent, which it may turn out to hold.
        let mut returning = crate::fast_hash::FxHashSet::default();
        let batches: Vec<_> = batches
            .into_iter()
            .map(|(i, batch)| {
                let rules = self.terrain_rules(self.guests[i].conn);
                let holds = self.chunk_holds(i);
                let (taken, mut bodies): (Vec<_>, Vec<_>) = batch
                    .near
                    .into_iter()
                    .filter_map(|(idx, chunk)| {
                        let at = (chunk.x, chunk.z);
                        match rules.as_ref() {
                            None => Some((
                                idx,
                                match holds.as_deref().and_then(|holds| {
                                    self.chunk_reference(chunk, world, &protos, holds)
                                }) {
                                    Some((hash, body)) => Body::Reference(at, hash, body),
                                    None => {
                                        let j = columns.add(chunk);
                                        if let Some(holds) = &holds {
                                            hashed.insert(j);
                                            if !holds.is_empty() {
                                                returning.insert(j);
                                            }
                                        }
                                        Body::Level(j)
                                    }
                                },
                            )),
                            Some(rules) => match self.protected_ready(rules, world, &protos, at)? {
                                super::terrain_view::Ready::Ordinary => {
                                    Some((idx, Body::Level(columns.add(chunk))))
                                }
                                ready => self
                                    .finish_protected_body(
                                        &mut protected,
                                        (rules.generation, at, false),
                                        chunk,
                                        world,
                                        &protos,
                                        ready,
                                    )
                                    .map(|body| (idx, Body::Saved(body))),
                            },
                        }
                    })
                    .unzip();
                let mut far = Vec::new();
                for (idx, column) in batch.far {
                    let body = match column {
                        Column::Level(chunk) if rules.is_some() => {
                            let Some(body) = self.protected_body(
                                &mut protected,
                                rules.as_ref().unwrap(),
                                chunk,
                                world,
                                &protos,
                                true,
                            ) else {
                                // The shared per-pass body budget filled after selection (it
                                // caps every body that is not a static shared one). Keep the
                                // nearest waiting column as the retry, but let the next scan
                                // advance past it first so a rejected column cannot starve
                                // the columns behind it.
                                self.guests.update(i, |g| {
                                    g.far_retry = Some(g.far_retry.map_or(idx, |old| old.min(idx)));
                                    g.far_retry_deferred = true;
                                });
                                continue;
                            };
                            body
                        }
                        Column::Level(chunk) => far_bodies
                            .entry((chunk.x, chunk.z))
                            .or_insert_with(|| {
                                Arc::<[u8]>::from(self.encoder.body_far(chunk, world))
                            })
                            .clone(),
                        Column::Saved(body) => body,
                    };
                    far.push(idx);
                    bodies.push(Body::Saved(body));
                }
                (i, taken, far, bodies)
            })
            .collect();
        let chunks = &columns.chunks;
        let encoding = std::time::Instant::now();
        self.encoder.warm(chunks);
        // A column one batch takes keeps its own buffer. One that several take is
        // copied into shared storage once, and each batch queues a reference to it. Shared also
        // when another player is, or will be, sent the column: its frame is compressed once for
        // them all.
        let shared =
            |j: usize| columns.uses[j] != 1 || self.encoder.in_zone((chunks[j].x, chunks[j].z));
        returning.retain(|&j| !shared(j));
        let mut encoded = self
            .encoder
            .bodies_sending(chunks, world, &protos, shared, returning);
        super::chunk_cache::stats()
            .body_ns
            .fetch_add(encoding.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // Before the sections' bytes are dropped: the hash lists their block entity blocks.
        let hashes: Vec<_> = encoded
            .iter()
            .enumerate()
            .map(|(j, body)| {
                hashed
                    .contains(&j)
                    .then(|| self.chunk_hash(chunks[j], world, &protos, body))
                    .flatten()
            })
            .collect();
        self.encoder.clear_batch_wire(chunks);
        super::chunk_cache::stats()
            .bodies
            .fetch_add(chunks.len() as u64, Ordering::Relaxed);
        for (i, taken, far, batch) in batches {
            let g = &self.guests[i];
            let keys = taken
                .iter()
                .map(|&i| g.chunk_queue[i])
                .chain(far.iter().map(|&i| g.far_queue[i]));
            let overlays = self.terrain_overlays(g.conn, world, keys);
            let protected = self.terrain_protected(g.conn, &g.dimension);
            let batch = self.tag_chunks(i, batch, chunks, &hashes, world, &protos);
            self.guests.update(i, |g| {
                for (_, body) in &batch {
                    match body {
                        Body::Reference(at, hash, _) => {
                            g.referenced.insert(*at, *hash);
                        }
                        Body::Level(j) => {
                            g.referenced.remove(&(chunks[*j].x, chunks[*j].z));
                        }
                        Body::Saved(_) => {}
                    }
                }
                let size = batch.len();
                // The single-player window shares the sections it is sent (handoff.rs).
                let memory = g.address == super::conn::MEMORY_ADDRESS;
                if size > 0 {
                    g.batch_quota -= size as f32;
                    g.send(&C::ChunkBatchStart(horizon_protocol::packets::Empty));
                    g.sender
                        .send_many(batch.into_iter().flat_map(|(tag, body)| {
                            tag.map(super::Body::Owned).into_iter().chain([match body {
                                Body::Level(j) => {
                                    if memory && !protected {
                                        super::handoff::offer(chunks[j]);
                                    }
                                    match &mut encoded[j] {
                                        super::Body::Owned(body) => {
                                            super::Body::Owned(std::mem::take(body))
                                        }
                                        super::Body::Shared(body) => {
                                            super::Body::Shared(Arc::clone(body))
                                        }
                                        super::Body::FromMod(body) => {
                                            super::Body::FromMod(std::mem::take(body))
                                        }
                                        super::Body::Run(run) => super::Body::Run(run.clone()),
                                    }
                                }
                                Body::Reference(_, _, body) => super::Body::Owned(body),
                                Body::Saved(body) => super::Body::Shared(body),
                            }])
                        }));
                    g.send(&C::ChunkBatchFinished(play::ChunkBatchFinished {
                        size: size as i32,
                    }));
                    g.first_batch_sent = true;
                    g.unacknowledged += 1;
                }
                if !overlays.is_empty() {
                    g.sender.send_many(overlays);
                }
                if watching {
                    // ChunkMap.markChunkPendingToSend, then PlayerChunkSender.sendChunk's end:
                    // Horizon picks a chunk only as it sends it.
                    for &idx in &taken {
                        let key = g.chunk_queue[idx];
                        if g.watched.insert(key) {
                            self.chunk_watches.push(g, ChunkWatchKind::Watch, key);
                        }
                    }
                    for &idx in &taken {
                        let key = g.chunk_queue[idx];
                        self.chunk_watches.push(g, ChunkWatchKind::Sent, key);
                    }
                }
                // Keep the original reverse order for snapshots and sent-chunk tracking.
                let near_keys = taken.iter().rev().map(|&idx| g.chunk_queue[idx]);
                let far_keys = far.iter().rev().map(|&idx| g.far_queue[idx]);
                if self.sync_attachments {
                    queue_snapshots(
                        &mut self.attachment_snapshots,
                        g.uuid,
                        near_keys.clone().map(|(x, z)| Holder::Chunk([x, z])),
                    );
                    if g.negotiated_attachment_sync() {
                        g.far_sent_chunks.extend(far_keys.clone());
                    }
                }
                if self.singleplayer_owner == Some(g.uuid) {
                    super::handoff::sent(g.dimension, near_keys.clone().chain(far_keys.clone()));
                }
                g.sent_chunks.extend(near_keys.chain(far_keys));
                g.far_cursor -= far.partition_point(|&idx| idx < g.far_cursor);
                if let Some(index) = &mut g.far_retry {
                    *index -= far.partition_point(|idx| *idx < *index);
                }
                remove_batch(&mut g.chunk_queue, &taken);
                g.view_sent |= g.chunk_queue.is_empty();
                remove_batch(&mut g.far_queue, &far);
            });
        }
    }

    /// ChunkMap.move's view change: the new centre, the chunks that left
    /// the view forgotten and the ones that entered it queued, closest first;
    /// past the view, the far ring's.
    fn update_view(&mut self, i: usize, watching: bool) {
        let (cx, cz) = self.guests[i].view_chunk();
        let r = self.guests[i].view_distance;
        let reach = self.reach(&self.guests[i]);
        if self.guests[i].center != Some((cx, cz)) {
            self.lan.shared.terrain.retain_reveals(
                self.guests[i].conn,
                &self.config.dimension,
                |&(x, _, z)| tracked(cx, cz, reach, x >> 4, z >> 4),
            );
        }
        self.guests.update(i, |g| {
            let old_center = g.center;
            if old_center == Some((cx, cz)) {
                return;
            }
            g.center = Some((cx, cz));
            // A teleport or dimension change queues a fresh view of hundreds of chunks.
            // Reset network guests back to ACK-paced slow-start instead of blasting
            // `max_unacknowledged * chunks_per_tick` (up to 640 chunks) unacknowledged.
            let jumped = match old_center {
                Some((ox, oz)) => {
                    (cx - ox).abs().max((cz - oz).abs()) > CHUNK_TELEPORT_JUMP_DISTANCE
                }
                None => g.first_batch_sent,
            };
            if jumped && g.address != super::conn::MEMORY_ADDRESS {
                g.max_unacknowledged = g.max_unacknowledged.min(1);
                g.chunks_per_tick = g.chunks_per_tick.min(CHUNK_INITIAL_PER_TICK);
                g.batch_quota = g.batch_quota.min(CHUNK_INITIAL_PER_TICK);
                g.stale_batches = g.unacknowledged;
            }
            if g.center_sent.take() != Some((cx, cz)) {
                g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                    x: cx,
                    z: cz,
                }));
            }
            // Chunks that left the view.
            let forget: Vec<_> = g
                .sent_chunks
                .iter()
                .copied()
                .filter(|&(x, z)| !tracked(cx, cz, reach, x, z))
                .collect();
            for (x, z) in forget {
                g.sent_chunks.remove(&(x, z));
                g.far_sent_chunks.remove(&(x, z));
                super::chunk_watch::unwatch(&mut self.chunk_watches, g, (x, z));
                g.send(&C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [x, z] }));
            }
            g.referenced.retain(|key, _| g.sent_chunks.contains(key));
            // Far columns have no attachment snapshots. Resend them as near chunks
            // after they enter the view, once the level has loaded them.
            g.far_sent_chunks.retain(|&(x, z)| {
                if tracked(cx, cz, r, x, z) {
                    g.sent_chunks.remove(&(x, z));
                    false
                } else {
                    true
                }
            });
            if watching && reach > r {
                // A far column the client keeps as it comes into the view is watched from here.
                let mut entered: Vec<_> = g
                    .sent_chunks
                    .iter()
                    .copied()
                    .filter(|&(x, z)| tracked(cx, cz, r, x, z) && !g.watched.contains(&(x, z)))
                    .collect();
                entered.sort_unstable();
                for key in entered {
                    g.watched.insert(key);
                    self.chunk_watches.push(g, ChunkWatchKind::Watch, key);
                }
            }
            g.far_cursor = 0;
            g.far_retry = None;
            g.far_retry_deferred = false;
            requeue(&mut g.chunk_queue, &g.sent_chunks, (cx, cz), r);
            // A smaller view may leave nothing to send.
            g.view_sent |= g.chunk_queue.is_empty();
            if reach > r {
                requeue_ring(&mut g.far_queue, &g.sent_chunks, (cx, cz), r, reach);
            } else {
                g.far_queue.clear();
            }
        });
    }

    /// PlayerChunkSender.sendNextChunks' choice: ready chunks, closest first,
    /// as many as the batch quota the client's acknowledgements pace allows,
    /// with their places in the queue. What the view leaves of the quota goes
    /// to the far ring, as far as its brake lets it reach. A memory connection
    /// that has not loaded yet sends every ready view column in that one
    /// batch; the quota recorded for it covers them, so the tick after
    /// `PlayerLoaded` is capped again.
    fn next_batch<'w>(
        &mut self,
        i: usize,
        world: &'w World,
        streaming: Option<&crate::streaming::Streaming>,
    ) -> Option<Batch<'w>> {
        let spare = self.far.as_ref().is_some_and(|far| far.spare());
        let budget = self.guests.update(i, |g| {
            let most = if spare {
                HORIZON_MAX_CHUNKS_PER_TICK
            } else if g.address == super::conn::MEMORY_ADDRESS {
                MEMORY_CHUNKS_PER_TICK
            } else {
                MAX_CHUNKS_PER_TICK
            };
            // The first ticks after a placement send no chunks, keeping the packet order a
            // vanilla client is compared against. A Horizon client over a socket needs none of
            // that; the memory connection's one full batch waits for more columns to be ready.
            let holds = !g.is_horizon() || g.address == super::conn::MEMORY_ADDRESS;
            if holds && self.ticks <= g.placed_at + 1 || g.unacknowledged >= g.max_unacknowledged {
                return None;
            }
            let pace_cap = chunk_pacing_cap(g)?;
            let rate = g.chunks_per_tick.min(most);
            g.batch_quota = (g.batch_quota + rate).min(rate.max(1.0));
            if g.batch_quota < 1.0 || (g.chunk_queue.is_empty() && g.far_queue.is_empty()) {
                return None;
            }
            Some((g.batch_quota.floor() as usize).min(pace_cap))
        })?;
        let g = &self.guests[i];
        // The integrated server's own player, still on the loading screen.
        // LAN guests and a client that has loaded keep the quota above.
        let burst = g.address == super::conn::MEMORY_ADDRESS && !g.loaded;
        let near_take = if burst { g.chunk_queue.len() } else { budget };
        // ChunkStatus.LIGHT needs its neighbours at INITIALIZE_LIGHT: a
        // column whose light layers would leave one out waits for it.
        let ready = |c: &Chunk| {
            c.lit
                && streaming.is_none_or(|streaming| {
                    neighbours_ready(
                        &world.chunks,
                        |x, z| streaming.proto_sections(x, z).is_some(),
                        c,
                    )
                })
        };
        let rules = self.terrain_rules(g.conn);
        let protos = |x, z| streaming.and_then(|s| s.proto_sections(x, z));
        let encode = super::terrain_view::EncodeContext {
            dimension: &self.config.dimension,
            encoder: &self.encoder,
            world,
            protos: &protos,
            include_far: self.far.is_some(),
        };
        let mut resident = rules
            .is_some()
            .then(|| self.terrain_resident.get_or_insert_default());
        let mut terrain_ready = |c: &Chunk| {
            rules.as_ref().is_none_or(|rules| {
                resident
                    .as_deref_mut()
                    .unwrap()
                    .get(&encode, rules, (c.x, c.z))
                    .is_some()
            })
        };
        let near: Vec<_> = g
            .chunk_queue
            .iter()
            .enumerate()
            .filter_map(|(idx, key)| Some((idx, &**world.chunks.get(key)?)))
            .filter(|(_, c)| ready(c))
            .take(if rules.is_some() {
                near_take.saturating_add(32)
            } else {
                usize::MAX
            })
            .filter(|(_, c)| terrain_ready(c))
            .take(near_take)
            .collect();
        let mut far = Vec::new();
        let mut cursor = g.far_cursor;
        let mut retry = None;
        if let (Some(ring), Some((cx, cz))) = (self.far.as_mut(), g.center) {
            // What the view left of the vanilla quota. A first-view burst can take more than that.
            let mut left = budget.saturating_sub(near.len());
            let len = g.far_queue.len();
            ring.serve(g.conn);
            // The columns not sent yet that the next batches need are looked for, unless the view
            // filled this one.
            let window = ring.window(if near.len() < budget { budget } else { 0 });
            let looks = super::far::LOOKS.max(2 * window);
            let mut pending = 0;
            // Walk from the first waiting column, including reads that could not join
            // the full queue. Reserve half the scan for advancing past stalled reads.
            // Offsets from the retry point keep both ranges disjoint across a wrap.
            let start = g.far_retry.unwrap_or(g.far_cursor) % len.max(1);
            let forward = (g.far_cursor + len - start) % len.max(1);
            // A column turned away at encode time sits behind the cursor; scanning from the
            // cursor this pass (and retrying it next pass) keeps one slot from selecting it
            // ahead of every later column on every pass. The skipped offsets below keep it
            // as the retry.
            let revisit = if g.far_retry_deferred {
                0
            } else {
                forward.min(looks / 2)
            };
            let mut next = 0;
            // Where the scan stood when the batch filled: the cursor goes no further for
            // what is only read ahead.
            let mut filled = (left == 0).then_some(0);
            for offset in (0..revisit).chain(forward..len).take(looks) {
                // A batch with quota left scans on whatever is waiting.
                if left == 0 && pending >= window {
                    break;
                }
                if next < offset {
                    retry.get_or_insert((start + next) % len);
                }
                next = offset + 1;
                let idx = (start + offset) % len;
                let (x, z) = g.far_queue[idx];
                if !tracked(cx, cz, ring.limit(), x, z) {
                    continue;
                }
                ring.ahead = left == 0;
                let column = match world.chunks.get(&(x, z)) {
                    // Far columns carry all their own saved light layers. They need no
                    // neighbour views, including at the edge of the level's loading buffer.
                    Some(c) if c.lit && terrain_ready(c) => Column::Level(c),
                    // A protected resident column may still need light or a worker's
                    // filtered body. Keep its place just like a pending disk read.
                    Some(_) if rules.is_some() => {
                        if len > looks || window > 0 {
                            retry.get_or_insert(idx);
                        }
                        pending += 1;
                        continue;
                    }
                    _ => match if let Some(rules) = &rules {
                        ring.saved_for_view(x, z, rules, world)
                    } else {
                        ring.saved(x, z)
                    } {
                        super::far::Saved::Body(body) => Column::Saved(body),
                        super::far::Saved::Missing => continue,
                        super::far::Saved::Waiting => {
                            if len > looks || window > 0 {
                                retry.get_or_insert(idx);
                            }
                            pending += 1;
                            continue;
                        }
                    },
                };
                if left == 0 {
                    // Read ahead: it waits for the next batch, which starts here.
                    retry.get_or_insert(idx);
                    pending += 1;
                    continue;
                }
                left -= 1;
                if left == 0 {
                    filled = Some(next);
                }
                far.push((idx, column));
            }
            if next < forward {
                retry.get_or_insert((start + next) % len);
            }
            cursor = (start + filled.unwrap_or(next).max(forward)) % len.max(1);
            // Keep delivery and batch removal in queue order even when the scan wrapped.
            far.sort_unstable_by_key(|(idx, _)| *idx);
        }
        // `update_chunks` subtracts the batch. Covering the near columns keeps that from going
        // negative, so the next tick's `.min(chunks_per_tick)` cap holds again.
        self.guests.update(i, |g| {
            g.far_cursor = cursor;
            g.far_retry = retry;
            // This scan took the deferred turn, if any; an encode rejection in
            // `update_chunks` sets it again for the next one.
            g.far_retry_deferred = false;
            if burst {
                g.batch_quota = g.batch_quota.max(near.len() as f32);
            }
        });
        (!near.is_empty() || !far.is_empty()).then_some(Batch { near, far })
    }

    /// `ChunkMap.resendBiomesForChunks`: each player in the level is sent,
    /// in one packet, the biomes of those of `columns` it has been sent
    /// (`getPlayers(pos, false)`), in the order given.
    pub fn resend_biomes(&mut self, world: &World, columns: &[(i32, i32)]) {
        if let Some(far) = self.far.as_mut() {
            for &(x, z) in columns {
                far.changed(x, z);
            }
        }
        let data: Vec<_> = columns
            .iter()
            .filter_map(|key| Some((*key, self.encoder.biome_data(world.chunks.get(key)?))))
            .collect();
        let watching: Vec<_> = self
            .guests
            .simulation_iter()
            .filter(|g| self.watches(g))
            .collect();
        let bodies = super::biome_resend::bodies(watching.iter().map(|g| &g.sent_chunks), &data);
        for (g, body) in watching.into_iter().zip(bodies) {
            if let Some(body) = body {
                g.send_chunks_biomes_body(body);
            }
        }
    }

    /// `ChunkHolder.broadcastChanges` where `ServerChunkCache.tick` runs it,
    /// before the block events: what changed since the last time (the last
    /// tick's block events, entities and block entities, this tick's
    /// scheduled and random ticks), as it is now.
    pub fn broadcast_changes(&mut self, world: &mut World) {
        if self.guests.iter().any(|g| self.here(g)) || self.viewed_here() {
            self.broadcast_light_changes(world);
            self.broadcast_block_changes(world);
        }
    }

    // ---- entities ------------------------------------------------------

    /// `ParticleTypes.STREAM_CODEC`'s value for `options`: the type's
    /// network id and the data it carries (`state` for the block particles).
    /// None for a particle whose data isn't sent from here (items).
    pub fn particle(
        &self,
        options: &crate::particles::ParticleOptions,
        state: Option<horizon_world::registry::BlockStateId>,
    ) -> Option<Particle> {
        use crate::particles::ParticleType as T;
        // A native mod's own type: no registry id, so the sentinel and the name.
        if let Some(name) = &options.mod_particle {
            return Some(Particle {
                id: horizon_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(ParticleData::Mod(name.to_string())),
            });
        }
        let name = format!("minecraft:{}", options.ty.name());
        let id = self.registry_id("minecraft:particle_type", &name)?;
        // The options' RGB as an RGB colour (`ARGB.colorFromFloat` without alpha).
        let rgb_int = |c: [f32; 3]| {
            let b = |v: f32| ((v.clamp(0.0, 1.0) * 255.0).round() as i32) & 255;
            (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
        };
        let c = options.color;
        let rgb = rgb_int([c[0], c[1], c[2]]);
        let data = match options.ty {
            T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble => {
                Some(ParticleData::State(state?.0 as i32))
            }
            T::Dust => Some(ParticleData::ColorScale(rgb, options.scale)),
            T::DustColorTransition => Some(ParticleData::ColorScale2(
                rgb,
                rgb_int(options.to_color),
                options.scale,
            )),
            T::Effect | T::InstantEffect => Some(ParticleData::ColorPower(rgb, options.scale)),
            T::EntityEffect | T::TintedLeaves | T::Flash => Some(ParticleData::Color(
                (((c[3].clamp(0.0, 1.0) * 255.0).round() as i32) << 24) | rgb,
            )),
            T::DragonBreath | T::SculkCharge | T::BubbleColumnUp | T::CurrentDown => {
                Some(ParticleData::Scalar(options.scale))
            }
            T::Shriek => Some(ParticleData::Delay(options.scale as i32)),
            T::Geyser | T::GeyserPlume => Some(ParticleData::Geyser(options.geyser?.0)),
            T::GeyserBase | T::GeyserPoof => {
                let (water_blocks, burst_impulse_base) = options.geyser?;
                Some(ParticleData::GeyserBase(water_blocks, burst_impulse_base))
            }
            T::Vibration => {
                use horizon_protocol::entity_data::PositionSource as NetworkPositionSource;
                use mod_api::client::particles::PositionSource;
                let (source, _, ticks) = options.vibration.as_ref()?;
                let source = match source {
                    PositionSource::Block(pos) => NetworkPositionSource::Block(*pos),
                    PositionSource::Entity { id, y_offset } => NetworkPositionSource::Entity {
                        id: *id,
                        y_offset: *y_offset,
                    },
                    _ => return None,
                };
                Some(ParticleData::Vibration {
                    source,
                    ticks: *ticks,
                })
            }
            T::Item => return item_particles::encode(self, id, options),
            // `TrailParticleOption(target, color, duration)`.
            T::Trail => {
                let (target, duration) = options.trail?;
                Some(ParticleData::Trail(target, rgb, duration))
            }
            _ => None,
        };
        Some(Particle { id, data })
    }

    /// `LivingEntity.updateSynchronizedMobEffectParticles`: DATA_EFFECT_PARTICLES
    /// (10) and DATA_EFFECT_AMBIENCE_ID (11) for an entity with `effects`.
    /// Nothing for an entity without effects (`removeEffectParticles`).
    pub fn effect_meta(
        &self,
        effects: impl IntoIterator<Item = crate::effects::ShownEffect>,
    ) -> Vec<(u8, i32, Value)> {
        let mut effects = effects.into_iter().peekable();
        if effects.peek().is_none() {
            return Vec::new();
        }
        let (particles, ambient) = crate::effects::effect_particles(effects);
        self.particle_meta(&particles, ambient)
    }

    fn effect_meta_into(
        &self,
        effects: impl IntoIterator<Item = crate::effects::ShownEffect>,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        let mut effects = effects.into_iter().peekable();
        if effects.peek().is_none() {
            return;
        }
        let (particles, ambient) = crate::effects::effect_particles(effects);
        self.particle_meta_into(&particles, ambient, meta);
    }

    /// The synchronized registry tables, available to helper threads.
    pub fn sync_data(&self) -> &SyncData {
        &self.sync
    }

    /// The stonecutter table `player`'s menu numbers its buttons by
    /// ([`stonecutter_table`]).
    pub fn stonecutter_table(
        &self,
        player: u128,
    ) -> Option<&std::sync::Arc<[crate::stations::Stonecutting]>> {
        stonecutter_table(self.singleplayer_owner, player, &self.sync)
    }

    /// DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID for `particles` and
    /// `ambient`, each left out at its default.
    pub fn particle_meta(
        &self,
        particles: &[crate::particles::ParticleOptions],
        ambient: bool,
    ) -> Vec<(u8, i32, Value)> {
        let particles: Vec<_> = (particles.iter())
            .filter_map(|p| self.particle(p, None))
            .collect();
        let mut meta = Vec::new();
        if !particles.is_empty() {
            meta.push((10, serializer::PARTICLES, Value::Particles(particles)));
        }
        if ambient {
            meta.push((11, serializer::BOOLEAN, Value::Bool(true)));
        }
        meta
    }

    fn particle_meta_into(
        &self,
        particles: &[crate::particles::ParticleOptions],
        ambient: bool,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        let particles: Vec<_> = particles
            .iter()
            .filter_map(|p| self.particle(p, None))
            .collect();
        if !particles.is_empty() {
            meta.push((10, serializer::PARTICLES, Value::Particles(particles)));
        }
        if ambient {
            meta.push((11, serializer::BOOLEAN, Value::Bool(true)));
        }
    }

    /// A player's DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID: vanilla's,
    /// or while a native mod listens to `effect_particle_modification`
    /// (`modified`) what the mods made of them. The game asks the mods when
    /// the effects change; until it has, the last answer goes out (nothing
    /// before the first), as vanilla's synched data keeps its last value.
    pub fn player_effect_meta(&self, g: &Guest, modified: bool) -> Vec<(u8, i32, Value)> {
        if modified {
            (g.modified_effect_particles.as_ref())
                .map(|m| m.meta.clone())
                .unwrap_or_default()
        } else {
            self.effect_meta(g.effects.list.iter().map(EffectInstance::shown))
        }
    }

    fn player_effect_meta_append(
        &self,
        g: &Guest,
        modified: bool,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        if modified {
            if let Some(m) = g.modified_effect_particles.as_ref() {
                meta.extend(m.meta.iter().cloned());
            }
        } else {
            self.effect_meta_into(g.effects.list.iter().map(EffectInstance::shown), meta);
        }
    }

    #[allow(dead_code)]
    fn player_state(
        &self,
        id: i32,
        uuid: u128,
        position: [f64; 3],
        rot: (f32, f32, f32),
        on_ground: bool,
        flags: (bool, bool, bool),
        body: BodyFlags,
        living_flags: i8,
        bed: Option<[i32; 3]>,
        skin: u8,
        main_hand: i32,
        health: f32,
        equipment: Vec<(u8, Option<horizon_protocol::item::Stack>)>,
        attributes: Vec<play::AttributeSnapshot>,
        effect_meta: Vec<(u8, i32, Value)>,
    ) -> EntityState {
        let (sneaking, sprinting, sleeping) = flags;
        let shared = shared_flags(sneaking, sprinting, &body);
        // Player.getDesiredPose (and updatePlayerPose's crawl): held pose first,
        // then sleeping, swimming, gliding, Riptide's spin, crouching.
        let pose = if let Some(held) = body.held_pose {
            held.id()
        } else if sleeping {
            2
        } else if body.swimming || body.crawling {
            3
        } else if body.gliding {
            1
        } else if body.spin_attack {
            4
        } else if sneaking || body.crouching {
            5
        } else {
            0
        };
        // Sized for every entry this and the callers (`stuck_meta`, `frozen_meta`, `shoulder_meta`)
        // add: built for every player every tick, it is not grown on the way.
        let mut meta = Vec::with_capacity(PLAYER_META_ENTRIES + effect_meta.len());
        if shared != 0 {
            meta.push((0, serializer::BYTE, Value::Byte(shared)));
        }
        if pose != 0 {
            meta.push((6, serializer::POSE, Value::Id(pose)));
        }
        // Always there: the trackers send the entries that changed, and an
        // item no longer in use is a change back to 0.
        meta.push((8, serializer::BYTE, Value::Byte(living_flags)));
        // LivingEntity.SLEEPING_POS: the others draw the player lying in it,
        // a player paired later too.
        if let Some(bed) = bed.filter(|_| sleeping) {
            meta.push((14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(Some(bed))));
        }
        if (health - 1.0).abs() > f32::EPSILON && health != 20.0 {
            meta.push((9, serializer::FLOAT, Value::Float(health)));
        }
        if skin != 0 {
            meta.push((16, serializer::BYTE, Value::Byte(skin as i8)));
        }
        // Avatar.DATA_PLAYER_MAIN_HAND (Avatar.java:38): anything but 1 is LEFT
        // (HumanoidArm.java:17), and RIGHT = 1, its default, is not sent.
        let arm = if main_hand == 1 { 1 } else { 0 };
        if arm != 1 {
            meta.push((15, serializer::HUMANOID_ARM, Value::Id(arm)));
        }
        meta.extend(effect_meta);
        EntityState {
            id,
            uuid,
            kind: "minecraft:player".into(),
            position,
            yaw: rot.0,
            pitch: rot.1,
            head_yaw: rot.2,
            on_ground,
            meta,
            forced_meta: [0; 4],
            // What a client still holds goes back to its default: the effect
            // swirls to none, the hand one holds LEFT back to RIGHT (send_dirty
            // sends defaults, entity.rs), and the skin parts to 0, every outer
            // layer hidden (Avatar.DATA_PLAYER_MODE_CUSTOMISATION).
            defaults: {
                let mut defaults = Vec::with_capacity(PLAYER_META_DEFAULTS);
                defaults.extend([
                    (10, serializer::PARTICLES, Value::Particles(Vec::new())),
                    (11, serializer::BOOLEAN, Value::Bool(false)),
                    (15, serializer::HUMANOID_ARM, Value::Id(1)),
                    (16, serializer::BYTE, Value::Byte(0)),
                ]);
                defaults
            },
            equipment,
            attributes,
            ..EntityState::default()
        }
    }

    /// Fill the fields shared by newly built and reusable player states.
    fn fill_player_state(
        state: &mut EntityState,
        position: [f64; 3],
        rot: (f32, f32, f32),
        on_ground: bool,
        flags: (bool, bool, bool),
        body: BodyFlags,
        living_flags: i8,
        bed: Option<[i32; 3]>,
        skin: u8,
        main_hand: i32,
        health: f32,
    ) {
        let (sneaking, sprinting, sleeping) = flags;
        let shared = shared_flags(sneaking, sprinting, &body);
        // Player.getDesiredPose (and updatePlayerPose's crawl): held pose first,
        // then sleeping, swimming, gliding, Riptide's spin, crouching.
        let pose = if let Some(held) = body.held_pose {
            held.id()
        } else if sleeping {
            2
        } else if body.swimming || body.crawling {
            3
        } else if body.gliding {
            1
        } else if body.spin_attack {
            4
        } else if sneaking || body.crouching {
            5
        } else {
            0
        };
        // Reserve the fixed entries this and the callers (`stuck_meta`, `frozen_meta`,
        // `shoulder_meta`) add. Effect metadata is appended separately and has variable size.
        state.meta.reserve(PLAYER_META_ENTRIES);
        if shared != 0 {
            state.meta.push((0, serializer::BYTE, Value::Byte(shared)));
        }
        if pose != 0 {
            state.meta.push((6, serializer::POSE, Value::Id(pose)));
        }
        // Always there: the trackers send the entries that changed, and an
        // item no longer in use is a change back to 0.
        state
            .meta
            .push((8, serializer::BYTE, Value::Byte(living_flags)));
        // LivingEntity.SLEEPING_POS: the others draw the player lying in it,
        // a player paired later too.
        if let Some(bed) = bed.filter(|_| sleeping) {
            state
                .meta
                .push((14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(Some(bed))));
        }
        if (health - 1.0).abs() > f32::EPSILON && health != 20.0 {
            state
                .meta
                .push((9, serializer::FLOAT, Value::Float(health)));
        }
        if skin != 0 {
            state
                .meta
                .push((16, serializer::BYTE, Value::Byte(skin as i8)));
        }
        // Avatar.DATA_PLAYER_MAIN_HAND (Avatar.java:38): anything but 1 is LEFT
        // (HumanoidArm.java:17), and RIGHT = 1, its default, is not sent.
        let arm = if main_hand == 1 { 1 } else { 0 };
        if arm != 1 {
            state
                .meta
                .push((15, serializer::HUMANOID_ARM, Value::Id(arm)));
        }
        // What a client still holds goes back to its default: the effect
        // swirls to none, the hand one holds LEFT back to RIGHT (send_dirty
        // sends defaults, entity.rs), and the skin parts to 0, every outer
        // layer hidden (Avatar.DATA_PLAYER_MODE_CUSTOMISATION).
        state.defaults.reserve(PLAYER_META_DEFAULTS);
        state.defaults.extend([
            (10, serializer::PARTICLES, Value::Particles(Vec::new())),
            (11, serializer::BOOLEAN, Value::Bool(false)),
            (15, serializer::HUMANOID_ARM, Value::Id(1)),
            (16, serializer::BYTE, Value::Byte(0)),
        ]);
        state.position = position;
        state.yaw = rot.0;
        state.pitch = rot.1;
        state.head_yaw = rot.2;
        state.on_ground = on_ground;
    }

    /// Convert only equipment whose full typed source changed, including body and saddle.
    #[allow(dead_code)]
    fn guest_equipment(&mut self, i: usize) -> Vec<(u8, Option<horizon_protocol::item::Stack>)> {
        for index in 0..equipment_cache::SLOTS {
            let g = &self.guests[i];
            let source = equipment_source(g, index);
            if !g.equipment_cache.is_stale(index, source) {
                continue;
            }
            let source = source.cloned();
            // A stack that only took damage or changed its count (armour and weapons in a fight, each hit) is not
            // converted again: its conversion is rewritten where the damage and the count sit.
            if let Some(stack) = source.as_ref()
                && self.guests[i].equipment_cache.patchable(index, stack)
            {
                self.guests
                    .update(i, |g| g.equipment_cache.patch(index, stack));
                // The conversion a patch leaves is the one a full conversion gives.
                #[cfg(debug_assertions)]
                {
                    let full = self.stack(&source);
                    debug_assert!(
                        self.guests[i].equipment_cache.converted(index) == full.as_ref(),
                        "a patched equipment conversion is the converted stack"
                    );
                }
                continue;
            }
            let converted = self.stack(&source);
            self.guests
                .update(i, |g| g.equipment_cache.store(index, source, converted));
        }
        self.guests[i].equipment_cache.equipment()
    }

    fn guest_equipment_into(
        &mut self,
        i: usize,
        equipment: &mut Vec<(u8, Option<horizon_protocol::item::Stack>)>,
    ) {
        for index in 0..equipment_cache::SLOTS {
            let g = &self.guests[i];
            let source = equipment_source(g, index);
            if !g.equipment_cache.is_stale(index, source) {
                continue;
            }
            let source = source.cloned();
            // A stack that only took damage or changed its count (armour and weapons in a fight, each hit) is not
            // converted again: its conversion is rewritten where the damage and the count sit.
            if let Some(stack) = source.as_ref()
                && self.guests[i].equipment_cache.patchable(index, stack)
            {
                self.guests
                    .update(i, |g| g.equipment_cache.patch(index, stack));
                // The conversion a patch leaves is the one a full conversion gives.
                #[cfg(debug_assertions)]
                {
                    let full = self.stack(&source);
                    debug_assert!(
                        self.guests[i].equipment_cache.converted(index) == full.as_ref(),
                        "a patched equipment conversion is the converted stack"
                    );
                }
                continue;
            }
            let converted = self.stack(&source);
            self.guests
                .update(i, |g| g.equipment_cache.store(index, source, converted));
        }
        self.guests[i].equipment_cache.equipment_into(equipment);
    }

    /// Whether an entity is tracked by the current dimension's level.
    pub fn tracks(&self, id: i32) -> bool {
        self.entities
            .get(&self.config.dimension)
            .is_some_and(|l| l.tracks(id))
    }

    /// A hide takes effect at broadcast, even though the next sweep removes the pair.
    /// Keep the usual allocation-free send for tracked entities nobody has hidden.
    pub fn entity_event_viewers(
        &self,
        id: i32,
        fresh_uuid: impl FnOnce() -> Option<u128>,
    ) -> Option<crate::fast_hash::FxHashSet<u32>> {
        let dimension = &self.config.dimension;
        let tracked = self
            .entities
            .get(dimension)
            .and_then(|level| level.tracked_uuid(id));
        if let Some(uuid) = tracked
            && !self.guests.iter().any(|g| g.tracker.entity_hidden(uuid))
        {
            return None;
        }
        let uuid = tracked
            .or_else(|| self.guests.find_entity(id, |_| true).map(|g| g.uuid))
            .or_else(fresh_uuid);
        Some(
            self.guests
                .iter()
                .filter(|g| self.watches(g) || g.views_level(dimension))
                .filter(|g| !uuid.is_some_and(|uuid| g.tracker.entity_hidden(uuid)))
                .map(|g| g.conn)
                .collect(),
        )
    }

    /// All entities as one client sees them: the world's and the other players.
    /// The level's entity states for the region trackers, by the chunk each was last seen in.
    pub fn lend_trackers(
        &mut self,
        regions: usize,
        region_of: impl Fn((i32, i32)) -> Option<usize>,
    ) -> Vec<Entities> {
        self.entities
            .entry(self.config.dimension.clone())
            .or_default()
            .lend(regions, region_of)
    }

    /// A region tracker for this (region) hub's level.
    pub fn set_tracker(&mut self, tracker: Entities) {
        self.entities.insert(self.config.dimension.clone(), tracker);
    }

    /// A region hub's tracker back in this (the server's) hub's, parked.
    pub fn park_tracker(&mut self, region: &mut Hub) {
        if let Some(t) = region.entities.remove(&region.config.dimension) {
            self.entities
                .entry(self.config.dimension.clone())
                .or_default()
                .park(t);
        }
    }

    /// Drops the chunk encoder caches, per-hub terrain encoder cache, and tracked entity state
    /// held by a recycled region shell without touching shared terrain view definitions or player
    /// assignments.
    pub fn reset_region_shell(&mut self) {
        self.ticks = 0;
        self.pending_kicks.clear();
        self.encoder.forget_cache();
        self.clear_terrain_cache();
        self.entities.clear();
        self.solids.clear();
        self.lids.clear();
        self.geysers.clear();
    }

    pub(in crate::lan) fn track_entities(&mut self, ctx: &mut TickCtx) {
        if let Some(level) = self.entities.get_mut(&self.config.dimension) {
            level.unpark();
        }
        let modified_particles =
            mod_api::__private::listened(mod_api::HookId::EffectParticleModification);
        let mut placed = std::mem::take(&mut self.entity_placed_scratch);
        placed.clear();
        placed.extend(
            (0..self.guests.len())
                .filter(|&i| self.here(&self.guests[i]) && self.guests[i].body_present()),
        );
        let mut states = std::mem::take(&mut self.guest_entity_states_scratch);
        let mut state_len = 0;
        for &i in &placed {
            if state_len == states.len() {
                states.push(EntityState::default());
            }
            let state = &mut states[state_len];
            state_len += 1;
            state.reset_reusing_equipment_and_attributes(
                self.guests[i].entity_id,
                self.guests[i].uuid,
                "minecraft:player",
            );
            self.guest_equipment_into(i, &mut state.equipment);
            let g = &self.guests[i];
            Self::fill_player_state(
                state,
                g.position,
                (g.yaw, g.pitch, g.head_yaw),
                g.on_ground,
                (g.sneaking, g.sprinting, g.sleeping),
                guest_body(g),
                g.living_flags,
                g.bed,
                g.info.model_customisation,
                g.info.main_hand,
                g.health,
            );
            if let Some(m) = g.motion.as_ref() {
                super::attributes::syncable_into(&m.attributes, &mut state.attributes);
            } else {
                state.attributes.clear();
            }
            self.player_effect_meta_append(g, modified_particles, &mut state.meta);
            // Leave room for the stuck, frozen and shoulder entries appended below, after
            // this player's effect metadata has added its variable number of entries.
            state.meta.reserve(PLAYER_META_ENTRIES);
            state.spectator = g.spectator();
            state.watching = g.watching;
            state.hidden = self.tracker_hidden(g.uuid);
            stuck_meta(&mut state.meta, &mut state.defaults, g.stuck);
            frozen_meta(state, g.motion.as_ref().map_or(0, |m| m.ticks_frozen));
            // Entity.getDeltaMovement: the server copy's, which a glide sends.
            if let Some(v) = g.motion.as_ref().map(|m| m.velocity) {
                state.velocity = [v.x, v.y, v.z];
            }
            shoulder_meta(state, g.shoulders);
        }
        self.entity_placed_scratch = placed;
        // `entity_set_disguise`: the clients are told the entities as the type a mod chose.
        let base_entities: Vec<&EntityState> =
            states[..state_len].iter().chain(ctx.entities).collect();
        let disguised = self.disguised_states(base_entities.iter().copied());
        let entities: Vec<&EntityState> = if disguised.is_empty() {
            base_entities
        } else {
            let by_id: crate::fast_hash::FxHashMap<i32, &EntityState> =
                disguised.iter().map(|d| (d.id, d)).collect();
            states[..state_len]
                .iter()
                .chain(ctx.entities)
                .map(|e| by_id.get(&e.id).copied().unwrap_or(e))
                .collect()
        };
        let disguise_dirty = std::mem::take(&mut self.disguise_dirty);
        // ChunkMap.tick: the level's entities, once for all its players.
        let mut level = self
            .entities
            .remove(&self.config.dimension)
            .unwrap_or_default();
        let mut joined = noted_last_tick(self.joined.remove(&self.config.dimension), self.ticks);
        if let Some(fresh) = self.fresh_joined.remove(&self.config.dimension) {
            joined.extend(fresh);
        }
        let joined = level.joined_states(&entities, joined);
        level.joined = joined;
        level.deferred_first = self
            .deferred_first
            .remove(&self.config.dimension)
            .unwrap_or_default();

        level.synced.clone_from(&self.synced);
        let mut outs = std::mem::take(&mut self.entity_out);
        let dimension = &self.config.dimension;
        // The viewers include the held players: they are shown the entities around them, but are
        // not among the entities shown; then the clients viewing the level (`viewed_levels`).
        let mut views = self.view_outs();
        let here = |g: &Guest| g.watches_level(dimension);
        // The prediction's replay excuses a client that may still have an entity that left it.
        let recording = self.recording();
        let mut gone = std::mem::take(&mut self.entity_gone);
        // Who has their camera on which entity: the viewers' ends of a repair are matched against it.
        let camera_watch: Vec<(i32, u128)> = self
            .guests
            .iter()
            .filter(|g| here(g))
            .filter_map(|g| Some((g.entity_id, g.camera_target?)))
            .collect();
        let mut viewers = self.guests.tracking_viewers(
            here,
            &mut outs,
            (&mut gone, recording),
            true,
            (dimension, &mut views),
        );
        level.range_percent = Some(self.entity_range_percent);
        level.alias = self.level_alias.clone();
        let mut lost_cameras = Vec::new();
        if !disguise_dirty.is_empty() {
            let uuids: Vec<u128> = disguise_dirty.iter().map(|d| d.0).collect();
            lost_cameras = level.repair(&uuids, &mut viewers);
            lost_cameras.retain(|lost| camera_watch.contains(lost));
            // An entity of another dimension keeps its mark until that dimension's pass.
            self.disguise_dirty
                .extend(disguise::not_in(&disguise_dirty, &entities, self.ticks));
        }
        let (types, sync) = (&mut self.entity_types, &self.sync);
        level.tick(&entities, &self.riding, &mut viewers, |kind| {
            entity_type(types, sync, kind)
        });
        // A client that lost the entity its camera was on (it was shown as another type) is put back on it once
        // it has the entity again.
        for (viewer, uuid) in lost_cameras {
            if let Some(v) = viewers.iter_mut().find(|v| v.entity_id == viewer)
                && let Some(camera_id) = v.tracker.id_of(uuid)
            {
                v.out.push(
                    play::Clientbound::SetCamera(play::SetCamera { camera_id })
                        .encode()
                        .into(),
                );
            }
        }
        drop(viewers);
        const MOB_BACKPRESSURE_LOW_BYTES: usize = 64 << 10;
        const MOB_BACKPRESSURE_HIGH_BYTES: usize = 256 << 10;
        const MOB_BACKPRESSURE_LOW_PINGS: u64 = 15;
        const MOB_BACKPRESSURE_HIGH_PINGS: u64 = 40;
        let any_congested = self.guests.iter().filter(|g| here(g)).any(|g| {
            g.address != super::conn::MEMORY_ADDRESS
                && (g.sender.pending.load(std::sync::atomic::Ordering::Relaxed)
                    >= MOB_BACKPRESSURE_LOW_BYTES
                    || g.record
                        .as_deref()
                        .is_some_and(|r| r.unanswered() >= MOB_BACKPRESSURE_LOW_PINGS))
        });
        let throttlable_mobs: Option<crate::fast_hash::FxHashSet<i32>> = any_congested.then(|| {
            entities
                .iter()
                .filter(|e| e.stepped && e.kind != "minecraft:player")
                .map(|e| e.id)
                .collect()
        });
        for (g, out) in self.guests.iter().filter(|g| here(g)).zip(outs.iter_mut()) {
            self.hold_sound_removals(g.conn, out);
        }
        let ticks = self.ticks;
        let mut rows = outs.iter_mut();
        let mut gone_rows = gone.iter_mut();
        self.guests.update_all(|g| {
            if !here(g) {
                return;
            }
            let out = rows.next().expect("one output per visible guest");
            let pressure = throttlable_mobs.as_ref().and_then(|mobs| {
                let pending = g.sender.pending.load(Ordering::Relaxed);
                let lag = g.record.as_deref().map_or(0, |r| r.unanswered());
                let severe =
                    pending >= MOB_BACKPRESSURE_HIGH_BYTES || lag >= MOB_BACKPRESSURE_HIGH_PINGS;
                (g.address != super::conn::MEMORY_ADDRESS
                    && (pending >= MOB_BACKPRESSURE_LOW_BYTES || lag >= MOB_BACKPRESSURE_LOW_PINGS))
                    .then_some((mobs, severe))
            });
            if let Some((mobs, severe)) = pressure {
                let older = g.sender.client_release();
                mob_flow::pace(&mut g.tracker, out, mobs, ticks, severe, older);
            } else {
                mob_flow::flush(&mut g.tracker, out);
            }
            g.sender.send_many(out.drain(..));
            let gone = gone_rows.next().expect("one output per visible guest");
            let slack = super::prediction::slack(std::array::from_fn(|i| {
                g.position[i] - g.previous_position[i]
            }));
            for at in gone.drain(..) {
                let block = at.map(|v| v.floor() as i32);
                if let Some(record) = g.record.as_deref_mut()
                    && super::prediction::near(g.position, block, slack)
                {
                    record.entity_gone(ticks);
                }
            }
        });
        self.entity_gone = gone;
        self.entity_out = outs;
        self.send_view_entities(views);
        self.entities.insert(self.config.dimension.clone(), level);
        drop(entities);
        self.guest_entity_states_scratch = states;
    }

    /// ServerPlayer.stopSleepInBed: the wake-up animation goes to the player
    /// and those tracking it, the pose is standing again and the sleep
    /// counter starts the wake-up fade (100).
    pub fn wake(&mut self, i: usize, wake_immediately: bool) {
        let Some(id) = self.guests.update(i, |g| {
            let head = g.bed.take();
            if head.is_none() && !g.sleeping {
                return None;
            }
            if let Some(head) = head {
                g.woke_from = Some(head);
            }
            g.sleeping = false;
            g.sleep_timer = if wake_immediately { 0 } else { 100 };
            if g.sent_bed.take().is_some() {
                g.sent_pose = crate::pose::Pose::Standing;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![
                        (6, serializer::POSE, Value::Id(0)),
                        (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None)),
                    ],
                }));
            }
            Some(g.entity_id)
        }) else {
            return;
        };
        // ClientboundAnimatePacket.WAKE_UP, via
        // ServerChunkCache.sendToTrackingPlayersAndSelf: the trackers and
        // the player itself, at whatever distance the tracking reaches.
        self.send_to_tracking_and_self(id, &C::Animate(play::Animate { id, action: 0 }));
    }

    // ---- per-player state ------------------------------------------------

    /// ServerPlayer.doTick: health, food, experience and the inventory menu.
    fn sync_player_state(&mut self, i: usize) {
        // LivingEntity.startSleeping / stopSleeping: the pose and the bed go
        // to the player too (its client lies down in the bed from them).
        self.guests.update(i, |g| {
            if g.bed != g.sent_bed {
                g.sent_bed = g.bed;
                let pose = if g.bed.is_some() { 2 } else { 0 };
                g.sent_pose = if g.bed.is_some() {
                    crate::pose::Pose::Sleeping
                } else {
                    crate::pose::Pose::Standing
                };
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![
                        (6, serializer::POSE, Value::Id(pose)),
                        (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(g.bed)),
                    ],
                }));
            }
        });
        // ServerPlayer.tick's CriteriaTriggers.TICK, then flushDirty, on the
        // player's first tick; ChunkMap.sendEntityChanges (after the entity
        // pass) then sends the dirty entity data, health first.
        let first_tick = self.guests[i].sent_health.is_none();
        if first_tick {
            let g = &self.guests[i];
            // ServerPlayer.tick's CriteriaTriggers.TICK, then flushDirty. A
            // player who has been here has had the tick's criteria already.
            if !g.advancements_loaded {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                let sync = self.sync.clone();
                self.guests.update(i, |g| {
                    if self.mods_loaded {
                        self.native_advancement_grants.push(TickGrants {
                            conn: g.conn,
                            player: g.uuid,
                            entity_id: g.entity_id,
                            name: g.name.clone(),
                            now_millis: now,
                            first_tick: true,
                            grants: sync.advancements.tick_candidates(&g.advancements),
                            sync,
                        });
                    } else {
                        let first = sync.advancements.first_tick(
                            &sync,
                            now,
                            &mut g.advancements,
                            &mut g.recipe_book,
                            &mut g.recipes_unlocked,
                        );
                        if let Some(add) = first.recipe_book_add {
                            g.send(&raw(ids::RECIPE_BOOK_ADD, add));
                        }
                        g.send(&raw(ids::UPDATE_ADVANCEMENTS, first.update_advancements));
                        g.advancements_visible = first.visible;
                        g.advancements_changed.clear();
                        g.quiet_advancements.clear();
                    }
                });
            } else {
                self.flush_advancements(i, true);
            }
            // ServerEntity.sendDirtyEntityData on the player's first tick: the
            // health its creation set is still dirty, and goes to the player too.
            let g = &self.guests[i];
            g.send(&C::SetEntityData(play::SetEntityData {
                id: g.entity_id,
                values: vec![(9, serializer::FLOAT, Value::Float(g.health))],
            }));
        }
        // ServerEntity.sendDirtyEntityData: the player's changed attribute
        // instances go to the player too (its trackers get them from
        // track_entities), in the same sendEntityChanges pass as the health,
        // after the entity tick that created them.
        self.guests.update(i, |g| {
            if let Some(m) = g.motion.as_mut() {
                let values = super::attributes::take_dirty(&mut m.attributes);
                if !values.is_empty() {
                    g.send(&C::UpdateAttributes(play::UpdateAttributes {
                        id: g.entity_id,
                        values,
                    }));
                }
            }
            // ServerEntity.sendDirtyEntityData: the air supply and the absorption
            // amount the server's body changed go to the player, whose HUD draws
            // them (bubbles, golden hearts).
            if let Some(m) = g.motion.as_ref() {
                let now = (m.air, m.health.absorption());
                let frozen = m.ticks_frozen;
                let mut values = Vec::new();
                if now.0 != g.sent_air.0 {
                    values.push((1, serializer::INT, Value::Int(now.0)));
                }
                if frozen != g.sent_frozen {
                    values.push((7, serializer::INT, Value::Int(frozen)));
                }
                if now.1.to_bits() != g.sent_air.1.to_bits() {
                    values.push((17, serializer::FLOAT, Value::Float(now.1)));
                }
                // Entity.DATA_NO_GRAVITY_ID (5): the player's own client stops falling too.
                if m.no_gravity != g.sent_no_gravity {
                    values.push((5, serializer::BOOLEAN, Value::Bool(m.no_gravity)));
                }
                if !values.is_empty() {
                    g.sent_air = now;
                    g.sent_frozen = frozen;
                    g.sent_no_gravity = m.no_gravity;
                    g.send(&C::SetEntityData(play::SetEntityData {
                        id: g.entity_id,
                        values,
                    }));
                }
            }
            // ServerEntity.sendDirtyEntityData: the shared flags go to the player
            // too, so the sprint a hit stops (Player.causeExtraKnockback) stops
            // on its client.
            let shared = shared_flags(g.sneaking, g.sprinting, &guest_body(g));
            if shared != g.sent_shared {
                g.sent_shared = shared;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(0, serializer::BYTE, Value::Byte(shared))],
                }));
            }
            if let Some(pose) = g.own_pose().filter(|p| *p != g.sent_pose) {
                g.sent_pose = pose;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(6, serializer::POSE, Value::Id(pose.id()))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the player's own data goes to
            // it too (ChunkMap.java:1352-1356); 1 is RIGHT, the rest LEFT.
            let arm = if g.info.main_hand == 1 { 1 } else { 0 };
            if arm != g.sent_main_hand {
                g.sent_main_hand = arm;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(15, serializer::HUMANOID_ARM, Value::Id(arm))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the parrots on the player's
            // shoulders go to the player too, whose own model draws them.
            if g.shoulders != g.sent_shoulders {
                let values = shoulder_changes(g.shoulders, g.sent_shoulders);
                g.sent_shoulders = g.shoulders;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values,
                }));
            }
            // ServerEntity.sendDirtyEntityData: the skin parts
            // (Avatar.DATA_PLAYER_MODE_CUSTOMISATION) the player's model shows, which
            // ServerPlayer.updateOptions copies from the client's information, go to the
            // player itself too. Its own entity is never tracked to it
            // (ChunkMap.TrackedEntity.updatePlayer skips the entity itself), so this is
            // the only way its client learns them and draws its outer layer (#17123).
            if g.info.model_customisation != g.sent_skin {
                g.sent_skin = g.info.model_customisation;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(16, serializer::BYTE, Value::Byte(g.sent_skin as i8))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the arrows and bee stingers stuck
            // in the player go to the player too, whose own model draws them.
            if g.stuck != g.sent_stuck {
                let values = [
                    (12, g.stuck.0, g.sent_stuck.0),
                    (13, g.stuck.1, g.sent_stuck.1),
                ]
                .into_iter()
                .filter(|(_, now, sent)| now != sent)
                .map(|(index, now, _)| (index, serializer::INT, Value::Int(now)))
                .collect();
                g.sent_stuck = g.stuck;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values,
                }));
            }
            // Sent when the health or the food level changes, or the saturation
            // reaches or leaves zero; a dead player's health of 0 too.
            let health = (g.health, g.food, g.saturation == 0.0);
            if g.sent_health != Some(health) {
                g.send(&C::SetHealth(play::SetHealth {
                    health: g.health,
                    food: g.food,
                    saturation: g.saturation,
                }));
                g.sent_health = Some(health);
            }
            // Exhaustion is omitted from SetHealth. A Horizon client that negotiated
            // the channel is sent it when it crosses a 0.05 step, in the same vitals
            // pass, so a threshold crossing's drop arrives with the saturation change.
            if g.negotiated_exhaustion_sync() {
                let exhaustion = exhaustion_sync::stepped(g.exhaustion());
                if exhaustion_sync::changed(g.sent_exhaustion, exhaustion)
                    && let Ok(data) = exhaustion_sync::encode(exhaustion)
                {
                    g.send(&C::CustomPayload(
                        horizon_protocol::packets::configuration::CustomPayload {
                            channel: exhaustion_sync::CHANNEL.into(),
                            data,
                        },
                    ));
                    g.sent_exhaustion = Some(exhaustion);
                }
            }
        });
        let conn = self.guests[i].conn;
        self.record_guest_vitals(conn);
        let xp = {
            let g = &self.guests[i];
            (g.xp_progress, g.xp_level, g.xp_total)
        };
        if self.guests[i].sent_xp != Some(xp) {
            self.guests.update(i, |g| {
                g.send(&C::SetExperience(play::SetExperience {
                    progress: xp.0,
                    level: xp.1,
                    total: xp.2,
                }));
                g.sent_xp = Some(xp);
            });
        }
        self.guests.update(i, |g| {
            if g.score != g.sent_score {
                g.sent_score = g.score;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(18, serializer::INT, Value::Int(g.score))],
                }));
            }
        });
        // AbstractContainerMenu.broadcastChanges for the inventory menu: the
        // slots are compared where they lie and only the changed ones copied.
        let mut changes = Vec::new();
        for slot in 0..46 {
            let now = self.guests[i].menu_slot_ref(slot);
            if now != self.guests[i].menu_sent[slot].as_ref() {
                changes.push(slot);
            }
        }
        for slot in changes {
            let now = self.guests[i].menu_slot(slot);
            let net = self.stack(&now);
            self.guests.update(i, |g| {
                g.menu_state = (g.menu_state + 1) & 0x7FFF;
                g.send(&C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 0,
                    state: g.menu_state,
                    slot: slot as i16,
                    item: net,
                }));
                g.menu_sent[slot] = now;
            });
        }
        // broadcastChanges syncs the carried stack right after the slots
        // (the inventory menu has no data slots after it).
        self.sync_carried(i);
    }
    /// `ServerRecipeBook.sendInitialRecipeBook`: each book's open and
    /// filtering flags, then every known recipe.
    fn send_initial_recipe_book(&self, i: usize) {
        let g = &self.guests[i];
        for packet in initial_recipe_book_packets(&self.sync, &g.recipe_book) {
            g.send(&packet);
        }
    }
    /// `PlayerList.reloadResources` (`/reload`): every player's advancements
    /// reload against the new data, then everyone gets the tags, and each
    /// player the recipes and their recipe book again.
    pub fn reload_resources(&mut self, sync: Arc<SyncData>, owners: &mut AdvancementOwners<'_>) {
        self.lan.shared.set_sync(sync.clone());
        self.sync = sync.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        for i in 0..self.guests.len() {
            // Converted under the old registries, even if advancements are not loaded.
            self.guests
                .update(i, |g| g.equipment_cache = Default::default());
            // PlayerAdvancements.reload: isFirstPacket again, the progress
            // read against the new tree; a player whose advancements were
            // never loaded does that on their first tick.
            if !self.guests[i].advancements_loaded {
                continue;
            }
            self.guests.update(i, |g| {
                g.advancements_visible.clear();
                g.quiet_advancements.clear();
            });
            let Some(state) = owners.state(&mut self.guests, i) else {
                continue;
            };
            state.changed.clear();
            if self.mods_loaded {
                sync.advancements.prune_progress(state.progress);
                let grants = sync.advancements.tick_candidates(state.progress);
                let g = &self.guests[i];
                self.native_advancement_grants.push(TickGrants {
                    conn: g.conn,
                    player: g.uuid,
                    entity_id: g.entity_id,
                    name: g.name.clone(),
                    now_millis: now,
                    first_tick: false,
                    grants,
                    sync: sync.clone(),
                });
            } else {
                let mut granted = Vec::new();
                if let Some(add) =
                    sync.advancements
                        .reload(&sync, now, state.progress, state.book, &mut granted)
                {
                    self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
                }
            }
        }
        if self.mods_loaded {
            self.native_reload_pending = true;
            return;
        }
        self.finish_reload_resources(owners);
    }

    /// Finish a reload only after its tick grants and their hooks have run.
    pub fn finish_reload_resources(&mut self, owners: &mut AdvancementOwners<'_>) {
        self.native_reload_pending = false;
        let sync = self.sync.clone();
        // broadcastAll(ClientboundUpdateTagsPacket).
        self.broadcast(&C::UpdateTags(sync.tags.clone()));
        // For each player: ClientboundUpdateRecipesPacket, then sendInitialRecipeBook.
        for i in 0..self.guests.len() {
            if !self.guests[i].placed {
                continue;
            }
            self.guests[i].send(&raw(ids::UPDATE_RECIPES, sync.recipes.clone()));
            if self.guests[i].brand == "horizon" {
                super::recipes::send_content(&self.guests[i]);
            }
            if let Some(state) = owners.state(&mut self.guests, i) {
                let packets = initial_recipe_book_packets(&sync, state.book);
                for packet in packets {
                    self.guests[i].send(&packet);
                }
            }
        }
    }

    fn advancement_task_guest(&self, task: &TickGrants) -> Option<usize> {
        if !Arc::ptr_eq(&self.sync, &task.sync) {
            return None;
        }
        self.guests.find_index_by_conn(task.conn, |g| {
            g.uuid == task.player && g.entity_id == task.entity_id
        })
    }

    /// The task's player's progress, from the same owner used for its mutation.
    pub fn advancement_task_progress<R>(
        &mut self,
        task: &TickGrants,
        owners: &mut AdvancementOwners<'_>,
        read: impl FnOnce(&crate::advancements::Progress) -> R,
    ) -> Option<R> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&mut self.guests, i)?;
        Some(read(state.progress))
    }

    /// Grant one queued criterion. The caller fires its hook before `reward_native_tick`.
    pub fn grant_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        owners: &mut AdvancementOwners<'_>,
    ) -> Option<bool> {
        let i = self.advancement_task_guest(task)?;
        let state = owners.state(&mut self.guests, i)?;
        task.sync
            .advancements
            .grant_tick(state.progress, grant, task.now_millis)
    }

    /// Apply rewards for the grant that completed the advancement, after its hook returns.
    pub fn reward_native_tick(
        &mut self,
        task: &TickGrants,
        grant: &super::advancements::CriterionGrant,
        owners: &mut AdvancementOwners<'_>,
    ) {
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&mut self.guests, i) else {
            return;
        };
        // The caller admits only the completing grant that survived its listeners.
        if let Some(add) =
            task.sync
                .advancements
                .reward_tick(&task.sync, state.progress, state.book, grant)
        {
            self.guests[i].send(&raw(ids::RECIPE_BOOK_ADD, add));
        }
    }

    /// Send the first advancement snapshot after all its grants and hooks.
    pub fn finish_native_first_tick(
        &mut self,
        task: &TickGrants,
        fresh: &[super::advancements::CriterionGrant],
        owners: &mut AdvancementOwners<'_>,
    ) {
        if !task.first_tick {
            return;
        }
        let Some(i) = self.advancement_task_guest(task) else {
            return;
        };
        let Some(state) = owners.state(&mut self.guests, i) else {
            return;
        };
        let mut unlocked = std::mem::take(state.unlocked);
        unlocked.retain(|id| state.book.knows(id));
        let add = task.sync.advancements.recipes_added(&unlocked, &task.sync);
        let (update, visible) = task.sync.advancements.first_snapshot(
            &task.sync,
            state.progress,
            fresh,
            task.now_millis,
        );
        state.changed.clear();
        self.guests.update(i, |guest| {
            if let Some(add) = add {
                guest.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            guest.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            guest.advancements_visible = visible;
            guest.quiet_advancements.clear();
        });
    }

    /// `PlayerAdvancements.flushDirty` and the recipes the player unlocked
    /// since (`ServerRecipeBook.addRecipes`), once the player's first tick
    /// has sent their advancements.
    pub fn flush_progress(&mut self, conn: u32) {
        if let Some(i) = self.guests.connection_index(conn)
            && self.guests[i].sent_health.is_some()
        {
            self.flush_advancements(i, true);
            // ServerPlayer.doTick: sendPostEffects when postEffectsDirty.
            if self.guests[i].post_effects_dirty {
                self.send_post_effects(i);
            }
        }
    }
    fn flush_advancements(&mut self, i: usize, show: bool) {
        let sync = self.sync.clone();
        self.guests.update(i, |g| {
            let mut unlocked = std::mem::take(&mut g.recipes_unlocked);
            // A recipe given and taken before this flush must not reappear.
            unlocked.retain(|id| g.recipe_book.knows(id));
            if let Some(add) = sync.advancements.recipes_added(&unlocked, &sync) {
                g.send(&raw(ids::RECIPE_BOOK_ADD, add));
            }
            let mut changed = std::mem::take(&mut g.advancements_changed);
            // ClientAdvancements.update has one show flag per packet. Keep
            // other completions in the same tick eligible for their toasts.
            // The initial snapshot already suppresses every toast.
            if !g.quiet_advancements.is_empty() {
                let mut quiet = std::mem::take(&mut g.quiet_advancements);
                if show && !g.advancements_visible.is_empty() {
                    quiet.retain(|index| changed.remove(index));
                    if let Some(update) = sync.advancements.update(
                        &sync,
                        &g.advancements,
                        &mut g.advancements_visible,
                        &quiet,
                        false,
                    ) {
                        g.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
                    }
                }
            }
            if let Some(update) = sync.advancements.update(
                &sync,
                &g.advancements,
                &mut g.advancements_visible,
                &changed,
                show,
            ) {
                g.send(&raw(ids::UPDATE_ADVANCEMENTS, update));
            }
        })
    }
    /// ClientboundAwardStatsPacket (`ServerStatsCounter.sendStats`): each
    /// statistic as its type and value by network id (`Stat.STREAM_CODEC`),
    /// then its count. Statistics the registries don't know are left out.
    pub fn send_stats(&self, conn: u32, stats: &[(String, String, i32)]) {
        let known: Vec<(i32, i32, i32)> = stats
            .iter()
            .filter_map(|(ty, key, count)| {
                let values = match ty.as_str() {
                    "minecraft:mined" => "minecraft:block",
                    "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
                    "minecraft:custom" => "minecraft:custom_stat",
                    _ => "minecraft:item",
                };
                Some((
                    self.sync.id("minecraft:stat_type", ty)?,
                    self.sync.id(values, key)?,
                    *count,
                ))
            })
            .collect();
        let mut w = horizon_protocol::buf::Writer::new();
        w.varint(known.len() as i32);
        for (ty, value, count) in known {
            w.varint(ty);
            w.varint(value);
            w.varint(count);
        }
        self.send_to(conn, &raw(ids::AWARD_STATS, w.data));
    }
    // ---- incoming ------------------------------------------------------
    /// The squared movement past 1.0E-5F (handlePlayerKnownMovement).
    fn moved_far(&self, i: usize, to: [f64; 3]) -> bool {
        let from = self.guests[i].position;
        let d: f64 = (0..3).map(|k| (to[k] - from[k]).powi(2)).sum();
        d > f64::from(1.0E-5_f32)
    }

    /// handlePlayerCommand's START_SPRINTING and STOP_SPRINTING: `setSprinting`, whose movement
    /// speed modifier the attributes then sync to the client (which takes the modifiers as sent:
    /// one without it would slow a sprinting client to a walk).
    fn set_sprinting(&mut self, i: usize, sprinting: bool) {
        self.guests.update_nameless(i, |g| {
            g.sprinting = sprinting;
            g.client_sprinting = sprinting;
            if let Some(m) = g.motion.as_mut() {
                let _ = m.set_sprint_modifier(sprinting);
            }
        });
    }

    /// The client started a use the server ignores: it is told again that it uses nothing
    /// (`LocalPlayer.onSyncedDataUpdated` stops it), or it would go on, slowed, until the key is let go.
    fn refuse_use(&self, i: usize) {
        let g = &self.guests[i];
        g.send(&C::SetEntityData(play::SetEntityData {
            id: g.entity_id,
            values: vec![(8, serializer::BYTE, Value::Byte(g.living_flags & !1))],
        }));
    }

    fn process_inbox(
        &mut self,
        i: usize,
        ctx: &mut TickCtx,
        events: &mut Vec<HostEvent>,
        begin: bool,
        held: &mut bool,
        dig_started: &mut bool,
        after_use: &mut bool,
        crossing_held: &mut bool,
    ) -> bool {
        let mut credits = Vec::new();
        // A click's trailing hand uses follow a preceding use (#29184), never a non-use hold
        // (a passage crossing, an attack or a sleep command) that holds the rest of the turn.
        // `after_use` lives in the drain: a packet held for the mods' ruling resumes the turn.
        // ServerGamePacketListenerImpl.tickPlayer ran between the last
        // tick's packets and these: resetPosition, and the moves it counted.
        if begin {
            self.guests.update(i, |g| {
                g.first_good = g.position;
                g.known_moves = g.received_moves;
                // ServerPlayer.tick: tickClientLoadTimeout.
                g.load_timeout = g.load_timeout.saturating_sub(1);
                if g.restart_grace.is_some() && !g.restart_protected() {
                    g.restart_grace = None;
                }
                // The game has handled last tick's events: what it left (a use it dropped) is not this tick's.
                if g.unhandled.is_empty() {
                    g.use_on_waits.clear();
                }
            });
        }
        // An action the game runs after this pass has a move queued behind it: the
        // move waits for the next tick, but what the client sent right after the
        // action, before that move, is still handled with it, as vanilla handles
        // every packet of the tick in order: the arm swing (it starts the attack
        // strength again, #7817), another drop (holding key.drop sends several a
        // tick; each reads the same position and slot as the one before it, #24560)
        // and the first START of the turn: MultiPlayerGameMode.startDestroyBlock sends the
        // ABORT of a dig it left and the START of the next block together, and a START
        // left for the next tick behind its ABORT took two server ticks for each
        // client tick, so insta-mined drops fell further and further behind (#28642).
        // Only one START a turn, and no ABORT or STOP after it: the game breaks a one-hit
        // block in the player tick, from its one dig slot, so a second START or a stale
        // ABORT handled before then would take the break away. And the other uses of a click
        // (Minecraft.startUseItem tries one hand, then the other), unless a START comes before
        // them: they need the block gone (#29184).
        loop {
            // What came with the player from another game is done first (`Guest::unhandled`): what is read
            // meanwhile would pile up behind it with its credit given back.
            if !self.guests[i].unhandled.is_empty() {
                break;
            }
            if self.discard_closed_input(i) || self.holds_for_move(i) {
                if self.pause_for_move(i, &mut credits, events) {
                    return true;
                }
                break;
            }
            if *held
                && !matches!(
                    self.guests[i].inbox.front(),
                    Some(
                        InboxItem::Packet(S::Punch(_), _)
                            | InboxItem::Packet(
                                S::PlayerAction(play::PlayerAction { action: 4 | 5, .. }),
                                _
                            )
                            | InboxItem::Raw(_, _)
                    )
                )
                && !(!*dig_started
                    && matches!(
                        self.guests[i].inbox.front(),
                        Some(InboxItem::Packet(
                            S::PlayerAction(play::PlayerAction { action: 0, .. }),
                            _
                        ))
                    ))
                && !(*after_use
                    && !*dig_started
                    && matches!(
                        self.guests[i].inbox.front(),
                        Some(InboxItem::Packet(
                            S::UseItemOn(_) | S::UseItem(_) | S::Interact(_),
                            _
                        ))
                    ))
            {
                break;
            }
            let Some(entry) = self.guests.update(i, |g| g.inbox.pop_front()) else {
                break;
            };
            let packet = match entry {
                InboxItem::Raw(delivery, credit) => {
                    if yield_raw(delivery, credit, events, &mut credits) {
                        return true;
                    }
                    continue;
                }
                InboxItem::Kept(packet, credit) => {
                    credits.extend(credit);
                    packet
                }
                InboxItem::Packet(packet, credit) => {
                    let heard_conn = self.guests[i].conn;
                    let Some((packet, credit)) =
                        self.hear_or_keep(heard_conn, packet, credit, &mut credits, events)
                    else {
                        return true;
                    };
                    credits.extend(credit);
                    packet
                }
            };
            let conn = self.guests[i].conn;
            // ServerPlayer.resetLastActionTime: every handler of a player's
            // own action resets it, movement only when it moved
            // (handlePlayerKnownMovement), PlayerInput once loaded.
            let acted = activity::counts_as_activity(
                &packet,
                self.guests[i].client_loaded(),
                self.guests[i].vehicle_good,
                |to| self.moved_far(i, to),
            );
            if acted || matches!(&packet, S::PickItemFromBlock(_) | S::PickItemFromEntity(_)) {
                let guest = &self.guests[i];
                if guest.restart_grace.is_some()
                    && guest.client_loaded()
                    && !matches!(&packet, S::PlayerInput(p) if p.flags == 0)
                    && !matches!(&packet, S::SetCarriedItem(p) if p.slot as usize == guest.selected)
                {
                    guest.restart_action(std::time::Instant::now());
                }
            }
            if acted {
                let value = self.ticks;
                self.guests
                    .update(i, |guest| guest.last_action_tick = value);
            }
            self.anticheat_packets_heard(i, &packet, events);
            match packet {
                // hasClientLoaded: these handlers ignore the player's actions until
                // the client says the level around it is loaded (or 60 ticks pass),
                // and while it is dead.
                S::PlayerAction(_)
                | S::UseItemOn(_)
                | S::UseItem(_)
                | S::Attack(_)
                | S::Interact(_)
                | S::SpectatorAction(_)
                | S::PlayerCommand(_)
                    if !self.guests[i].client_loaded() => {}
                // While landing on a server trip (matching `move_player`), block
                // gameplay actions, but preserve sprint-state reports (1 = START_SPRINTING,
                // 2 = STOP_SPRINTING) and acknowledge discarded predicted block/item
                // interactions so client predictions do not stay unresolved.
                // What the client did with its own hands stands on its side and is never sent again, and
                // vanilla has no such wait: a RELEASE_USE_ITEM (6) or CANCEL_USE_ITEM (7) dropped here leaves
                // the server using an item the client let go. Held by a teleport the player is already where
                // they act from, so their drops (4, 5) and hand swaps (8) are handled too; on any other trip
                // they get their slots back.
                S::PlayerAction(p)
                    if self.guests[i].landing
                        && !matches!(p.action, 6 | 7)
                        && !(self.guests[i].tp_held && matches!(p.action, 4 | 5 | 8)) =>
                {
                    match p.action {
                        0..=3 => self.ack(conn, p.sequence),
                        4 | 5 => self.send_inventory(i),
                        _ => {}
                    }
                }
                S::UseItemOn(p) if self.guests[i].landing => {
                    self.ack(conn, p.sequence);
                }
                S::UseItem(p) if self.guests[i].landing => {
                    self.ack(conn, p.sequence);
                    self.refuse_use(i);
                }
                S::Attack(_) | S::Interact(_) | S::SpectatorAction(_) if self.guests[i].landing => {
                }
                S::PlayerCommand(p) if self.guests[i].landing && !matches!(p.action, 1 | 2) => {}
                // handleAcceptTeleportPacket.
                S::AcceptTeleportation(p) => {
                    let recording = self.recording();
                    let g = &self.guests[i];
                    if p.id == g.teleport_counter && g.awaiting_teleport.is_none() {
                        self.kick(conn, invalid_movement());
                        continue;
                    }
                    if let Some((id, at)) = g.awaiting_teleport
                        && id == p.id
                    {
                        if p.x.is_nan()
                            || p.y.is_nan()
                            || p.z.is_nan()
                            || !p.yaw.is_finite()
                            || !p.pitch.is_finite()
                        {
                            self.kick(conn, invalid_movement());
                            continue;
                        }
                        self.guests.update(i, |g| {
                            g.position = at;
                            g.awaiting_teleport = None;
                            g.teleport_barrier_ping = None;
                            // The prediction's replay starts again where the client now is.
                            if recording {
                                let kept = g.awaiting_keeps_motion;
                                let flying = g.abilities.flying;
                                g.record
                                    .get_or_insert_default()
                                    .teleported_with_flight(at, kept, flying);
                            }
                        });
                        let rot = (p.yaw, p.pitch);
                        self.position_change(
                            i,
                            at,
                            rot,
                            0,
                            (true, true),
                            Hearing::Confirmation,
                            ctx,
                            events,
                        );
                    }
                }
                // handlePlayerAbilities: the client flies only if it may.
                S::PlayerAbilities(p) => {
                    self.guests.update(i, |g| {
                        let flying = p.flags & 2 != 0 && g.abilities.may_fly;
                        // The change is the game's to announce (the mods may refuse it).
                        if flying != g.abilities.flying {
                            g.abilities.flying = flying;
                            events.push(HostEvent::Flight { conn, flying });
                        }
                    });
                }
                S::MovePlayerPos(p) => {
                    self.move_player(i, Some([p.x, p.y, p.z]), None, p.flags, ctx, events);
                }
                S::MovePlayerPosRot(p) => {
                    let (pos, rot) = ([p.x, p.y, p.z], (p.yaw, p.pitch));
                    self.move_player(i, Some(pos), Some(rot), p.flags, ctx, events);
                }
                S::MovePlayerRot(p) => {
                    self.move_player(i, None, Some((p.yaw, p.pitch)), p.flags, ctx, events);
                }
                S::MovePlayerStatus(p) => {
                    self.move_player(i, None, None, p.flags, ctx, events);
                }
                S::CustomPayload(p)
                    if p.channel == horizon_protocol::player_displacement::CHANNEL =>
                {
                    // The echo and ordinary movement arrive on the same play stream.
                    self.guests
                        .update(i, |g| g.acknowledge_player_displacement(&p.data));
                }
                S::CustomPayload(p) if p.channel == horizon_protocol::chunk_ref::CHANNEL => {
                    self.chunk_miss(i, &p.data);
                }
                S::CustomPayload(p)
                    if p.channel == horizon_protocol::passage_sync::CROSS_CHANNEL =>
                {
                    *held = self.passage_leg(i, p, ctx, events);
                    *crossing_held = *held;
                    *after_use = false;
                }
                // handleAcceptPlayerLoad: markClientLoaded.
                S::PlayerLoaded(_) => {
                    self.guests.update(i, |g| {
                        g.loaded = true;
                        g.loading = false;
                        g.load_timeout = 0;
                        events.push(HostEvent::PlayerLoaded(conn));
                    });
                }
                // PlayerChunkSender.onChunkBatchReceivedByClient.
                S::ChunkBatchReceived(p) => {
                    self.guests.update(i, |g| {
                        g.unacknowledged = g.unacknowledged.saturating_sub(1);
                        // Worker decoding can put a batch's start and finish on different
                        // frames. Keep the in-process owner at its own cap so waiting
                        // for a frame cannot throttle delivery to one column per tick.
                        if g.address == super::conn::MEMORY_ADDRESS {
                            g.chunks_per_tick = MEMORY_CHUNKS_PER_TICK;
                            if g.unacknowledged == 0 {
                                g.batch_quota = 1.0;
                            }
                            g.max_unacknowledged = 10;
                            return;
                        }
                        if g.stale_batches > 0 {
                            g.stale_batches -= 1;
                            if g.unacknowledged == 0 {
                                g.batch_quota = 1.0;
                            }
                            return;
                        }
                        let most = if g.is_horizon() {
                            HORIZON_MAX_CHUNKS_PER_TICK
                        } else {
                            MAX_CHUNKS_PER_TICK
                        };
                        let requested = if p.chunks_per_tick.is_nan() {
                            0.01
                        } else {
                            p.chunks_per_tick.clamp(0.01, most)
                        };
                        let congested = chunk_is_throttled(g);
                        if congested {
                            let damped = (g.chunks_per_tick * 0.5).max(CHUNK_THROTTLE_BATCH as f32);
                            g.chunks_per_tick = requested.min(damped);
                            g.max_unacknowledged = g.max_unacknowledged.saturating_sub(1).max(1);
                        } else {
                            let growth_cap = (g.chunks_per_tick * CHUNK_MAX_RATE_GROWTH)
                                .max(CHUNK_INITIAL_PER_TICK);
                            g.chunks_per_tick = requested.min(growth_cap);
                            g.max_unacknowledged = (g.max_unacknowledged + 1).min(10);
                        }
                        if g.unacknowledged == 0 {
                            g.batch_quota = 1.0;
                        }
                    });
                }
                S::Pong(p) => {
                    let heard = self.anticheat_pong(i, p.id);
                    let ticks = self.ticks;
                    self.guests.update(i, |g| {
                        // The pings still out when this one was answered, by tick
                        // distance: the record's own count misses those sent before
                        // the first pong made it, and would seed the baseline at 0.
                        // A mod's ping has its own id, which says nothing of the queue.
                        if let Some(last) = g
                            .record
                            .as_deref()
                            .and_then(|r| r.last_pinged())
                            .filter(|_| heard)
                        {
                            let unanswered = last.saturating_sub(u64::from(p.id as u32));
                            match g.chunk_baseline_pings {
                                None => {
                                    g.chunk_baseline_pings = Some(unanswered);
                                    g.chunk_baseline_tick = ticks;
                                }
                                Some(base) if unanswered < base => {
                                    g.chunk_baseline_pings = Some(unanswered);
                                    g.chunk_baseline_tick = ticks;
                                }
                                Some(base)
                                    if unanswered > base
                                        && g.unacknowledged == 0
                                        && ticks.saturating_sub(g.chunk_baseline_tick) >= 100 =>
                                {
                                    g.chunk_baseline_pings = Some(base + 1);
                                    g.chunk_baseline_tick = ticks;
                                }
                                _ => {}
                            }
                        }
                    });
                    // The event only tells the mods, and only of an answer to a ping the server
                    // sent (used up by it): nothing is queued for the rest, or with no listener.
                    // Without a listener the ledger is still kept, so one listening later is not
                    // fed stale pings.
                    let answers_a_ping = self.guests.get(i).is_some_and(|g| {
                        g.pings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .answered(p.id, std::time::Instant::now())
                    });
                    if self.pong_listened && answers_a_ping {
                        events.push(HostEvent::Pong { conn, id: p.id });
                    }
                }
                // ServerGamePacketListenerImpl.handlePingRequest: echo on this connection.
                S::PingRequest(p) => self.send_to(conn, &C::PongResponse(p)),
                // handleAttack is the game's too: a move queued behind an attack would move
                // the player (or land them on the ground, losing a falling attack's critical
                // hit) before the game checks their reach and state.
                S::Attack(p) => {
                    self.guests.update(i, |g| g.anticheat.digs.released());
                    if !self.anticheat_attack(i, p.id, ctx, events) {
                        events.push(HostEvent::Packet(conn, Box::new(S::Attack(p))));
                        *held = self.move_queued(i);
                        *after_use = false;
                    } else {
                        self.record_rejected_attack(i, p.id);
                    }
                }
                S::Punch(p) => {
                    self.anticheat_swing(i);
                    events.push(HostEvent::Packet(conn, Box::new(S::Punch(p))));
                }
                S::ClientTickEnd(_) => {
                    // handleClientTickEnd: no move this tick, no known movement.
                    // A rider's move came with its vehicle's packet, not its own.
                    // The movement reset is queued behind the packets already handed
                    // to the game: a MoveVehicle of this drain sets the movement when
                    // the game dispatches it, and the reset must keep that move for the
                    // tick, not zero it before the move runs (vanilla's main thread
                    // handles the two in packet order). The position flag and the
                    // anticheat tick end have no queued move to wait for.
                    // A player's own moves were made in this drain already: what this tick
                    // ended with goes along, before a later client tick's move changes it.
                    let known = self.guests.update(i, |g| {
                        let sprinting = g.client_sprinting && g.position_this_tick;
                        g.anticheat.inventory_tracker.tick_end(sprinting);
                        g.position_this_tick = false;
                        g.anticheat.digs.tick_end();
                        g.vehicle.is_none().then(|| g.end_movement_tick())
                    });
                    events.push(HostEvent::TickEnd(conn, known));
                    self.anticheat_tick_end(i, events);
                }
                // ServerGamePacketListenerImpl.handleRecipeBookSeenRecipePacket:
                // the display the player looked at stops being a new one, so
                // the next `RecipeBookAdd` it is sent does not animate.
                S::RecipeBookSeenRecipe(p) => {
                    let seen = self
                        .sync
                        .advancements
                        .recipe_of_display(p.recipe)
                        .map(str::to_owned);
                    if let Some(id) = seen {
                        self.guests
                            .update(i, |g| g.recipe_book.remove_highlight(&id));
                    }
                }
                // ServerGamePacketListenerImpl.handleSeenAdvancements: the tab the
                // player opened, kept when it names a root with a display
                // (`PlayerAdvancements.setSelectedTab` leaves the tab empty otherwise),
                // and answered with the tab it now keeps when that changed. An id the
                // server has no advancement for changes nothing.
                S::SeenAdvancements(p) => {
                    if p.action == 0
                        && let Some(id) = p.tab
                        && let Some(keep) = self.sync.advancements.selectable(&id)
                    {
                        let tab = keep.then_some(id);
                        self.guests.update(i, |g| {
                            if g.selected_tab != tab {
                                g.selected_tab = tab.clone();
                                g.send(&C::SelectAdvancementsTab(play::SelectAdvancementsTab {
                                    tab,
                                }));
                            }
                        });
                    }
                }
                // ServerGamePacketListenerImpl.handleRecipeBookChangeSettingsPacket.
                S::RecipeBookChangeSettings(p) => {
                    if let Some(book) = crate::recipe_book::BookType::ALL.get(p.book_type as usize)
                    {
                        self.guests.update(i, |g| {
                            let settings = &mut g.recipe_book;
                            let changed = settings.open[book.index()] != p.open
                                || settings.filtering[book.index()] != p.filtering;
                            settings.open[book.index()] = p.open;
                            settings.filtering[book.index()] = p.filtering;
                            if changed {
                                events.push(HostEvent::RecipeBookSettings {
                                    conn,
                                    book: p.book_type,
                                    open: p.open,
                                    filtering: p.filtering,
                                });
                            }
                        });
                    }
                }
                S::ClientInformation(info) => {
                    let (was_hat, hat, chat_vis_changed) = self.guests.update(i, |g| {
                        // PlayerModelPart.HAT (bit 6): the tab list shows the hat layer.
                        let was_hat = g.info.model_customisation & 0x40 != 0;
                        let was_chat_vis = g.info.chat_visibility;
                        // max(2).min(view), not clamp: a live management value
                        // below 2 would cross the bounds and panic (horizon-rust/horizon#8118).
                        g.view_distance = i32::from(info.view_distance)
                            .max(2)
                            .min(self.config.view_distance);
                        let old_info = self.mods_loaded.then(|| Box::new(g.info.clone()));
                        g.info = info;
                        if let Some(old) = old_info {
                            let new = Box::new(g.info.clone());
                            events.push(HostEvent::ClientInformation(conn, old, new));
                        }
                        g.center = None;
                        let hat = g.info.model_customisation & 0x40 != 0;
                        let chat_vis_changed = g.info.chat_visibility != was_chat_vis;
                        // The status sample lists the player only if they allow it.
                        self.lan.shared.set_listed(g.uuid, g.info.allows_listing);
                        (was_hat, hat, chat_vis_changed)
                    });
                    if chat_vis_changed
                        && self.guests[i].placed
                        && self.guests[i].participates_online()
                    {
                        self.publish_guest(&self.guests[i]);
                    }
                    // ServerGamePacketListenerImpl.handleClientInformation: UPDATE_HAT to everyone.
                    if hat != was_hat {
                        self.broadcast_tab(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                            actions: 128,
                            entries: vec![play::PlayerInfo {
                                uuid: self.guests[i].uuid,
                                show_hat: Some(hat),
                                ..Default::default()
                            }],
                        }));
                    }
                }
                S::PlayerInput(p) => {
                    self.guests.update(i, |g| {
                        g.input = p.flags;
                        if g.client_loaded() {
                            // The events only tell the mods: nothing is queued with none loaded.
                            let listening = self.mods_loaded;
                            if listening {
                                events.push(HostEvent::Input {
                                    conn,
                                    flags: i32::from(p.flags),
                                });
                            }
                            let sneaking = p.flags & 32 != 0;
                            if g.sneaking != sneaking {
                                g.sneaking = sneaking;
                                if listening {
                                    events.push(HostEvent::Sneak { conn, sneaking });
                                }
                            }
                        }
                    });
                    // handlePlayerInput only records keys and updates crouching.
                    // Sprinting persists after the sprint key is released (or
                    // starts with a double tap); PlayerCommand changes it.
                }
                S::PlayerCommand(p) => match p.action {
                    // OPEN_INVENTORY (the ridden mount's inventory) and
                    // START_FALL_FLYING (checked against the guest's chest slot
                    // and effects) are the game's.
                    // START_RIDING_JUMP and STOP_RIDING_JUMP: the vehicle's
                    // PlayerRideableJumping (handleStartJump / handleStopJump).
                    3..=6 => {
                        events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                    }
                    1 | 2 => {
                        let sprinting = p.action == 1;
                        let changed = self.guests[i].sprinting != sprinting;
                        self.set_sprinting(i, sprinting);
                        // The game tells the mods of a change.
                        if changed {
                            events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                        }
                    }
                    // STOP_SLEEPING: the game wakes the guest after the mods hear it
                    // (`stopSleepInBed`), and the rest of this turn waits for that wake:
                    // a move sent after it must not run while the guest still sleeps.
                    0 => {
                        events.push(HostEvent::Packet(conn, Box::new(S::PlayerCommand(p))));
                        *held = true;
                        *after_use = false;
                    }
                    _ => {}
                },
                S::Chat(c) => self.handle_chat(i, c, events),
                S::ChatAck(p) => self.chat_ack(i, p.offset, events),
                S::ChatSessionUpdate(p) => self.chat_session_update(i, p, events),
                // handlePlayerAction is the game's, run after this pass, and a move
                // queued behind it waits for the next tick, as vanilla handles the
                // packets in order. For a dig starting, stopping or finishing, the
                // move is checked against the block the player just broke and falls
                // through, so it would be sent back. A drop, a RELEASE_USE_ITEM (a
                // bow's arrow, a trident, a spear) and a stab use the player's
                // position and known movement now (#8423): shot after the move, an
                // arrow left the position of the tick after the release, a tick
                // ahead of the camera's instead of a tick behind it. A STAB (9) does
                // not hold the move: held a tick, the jump the move carries
                // (handlePlayerPositionChange's jumpFromGround) ran a tick after the
                // Lunge's impulse, and the server took two moves in the next tick
                // (lunge_motion, every jump phase).
                S::PlayerAction(p) => {
                    self.anticheat_dig_packet(i, p.action, p.pos);
                    let stab = p.action == 9;
                    // RELEASE_USE_ITEM and CANCEL_USE_ITEM, for the prediction's record: in the
                    // tick being heard. SWAP_ITEM_WITH_OFFHAND gives the hand in use the other's
                    // item, and the client goes on using only the same item
                    // (`LivingEntity.updatingUsingItem`).
                    let swapped = |g: &Guest| {
                        let main = g.inventory.get(g.selected).and_then(Option::as_ref);
                        main.map(|s| &s.item) != g.offhand.as_ref().map(|s| &s.item)
                    };
                    self.guests.update(i, |g| {
                        let stops = p.action == 6 || p.action == 7 || (p.action == 8 && swapped(g));
                        if g.heard_use.is_some() && stops {
                            g.heard_use = None;
                            if let Some(record) = g.record.as_mut() {
                                record.released();
                            }
                        }
                    });
                    *dig_started |= p.action == 0;
                    events.push(HostEvent::Packet(conn, Box::new(S::PlayerAction(p))));
                    // The crossing's hold outlasts this action's own: only the passage
                    // decision ends it, not a START or a drop the hold let through.
                    *held = *crossing_held || (!stab && self.move_queued(i));
                }
                // handleUseItem uses the player's position and known movement now:
                // a later move must not overtake a throw before the game runs it.
                S::UseItem(p) => {
                    let (off_hand, sequence) = (p.hand == 1, p.sequence);
                    events.push(HostEvent::Packet(conn, Box::new(S::UseItem(p))));
                    self.guests.update(i, |g| {
                        g.heard_use = Some(off_hand);
                        if let Some(record) = g.record.as_mut() {
                            record.used(sequence);
                        }
                    });
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // handleSetCarriedItem is the game's. For the prediction's record: a main-hand use
                // stops on the client where the new slot holds another item, in the tick being
                // heard.
                S::SetCarriedItem(p) => {
                    self.guests.update(i, |g| {
                        let item = |slot: usize| {
                            let stack = g.inventory.get(slot).and_then(Option::as_ref);
                            stack.map(|s| s.item.clone())
                        };
                        let to = usize::try_from(p.slot).ok();
                        if g.heard_use == Some(false)
                            && to.is_some_and(|to| item(to) != item(g.selected))
                        {
                            g.heard_use = None;
                            if let Some(record) = g.record.as_mut() {
                                record.released();
                            }
                        }
                    });
                    events.push(HostEvent::Packet(conn, Box::new(S::SetCarriedItem(p))));
                }
                // handleUseItemOn is the game's too, and BlockItem.canPlace checks
                // the player's box where they clicked from (Level.isUnobstructed), as
                // their client's prediction did. After the move behind it, a player
                // jumping up a pillar was already clear of the cell their client had
                // refused: the block went down without the place sound that only the
                // placer's client plays (BlockItem.place's playSound(player, ...)).
                S::UseItemOn(p) => {
                    self.block_used(i, p.pos, p.face);
                    let waiting = self.guests[i].awaiting_teleport.is_some();
                    self.guests.update(i, |g| {
                        g.use_on_waits.push_back(waiting);
                        if let Some(record) = g.record.as_mut() {
                            record.block_used(p.sequence);
                        }
                    });
                    events.push(HostEvent::Packet(conn, Box::new(S::UseItemOn(p))));
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // handleInteract is the game's too, like handleAttack above: a move queued
                // behind it waits for the next tick.
                S::Interact(p) => {
                    events.push(HostEvent::Packet(conn, Box::new(S::Interact(p))));
                    *held = *held || self.move_queued(i);
                    *after_use = true;
                }
                // ContainerInput's codec (ByIdMap, OutOfBoundsStrategy.ZERO) reads an
                // unknown click type as PICKUP.
                S::ContainerClick(mut p) => {
                    if !(0..=6).contains(&p.input) {
                        p.input = 0;
                    }
                    self.guests
                        .update(i, |g| g.anticheat.inventory_tracker.arrived());
                    events.push(HostEvent::Packet(conn, Box::new(S::ContainerClick(p))));
                }
                // ServerboundSelectBundleItemPacket's constructor: no index below -1.
                S::SelectBundleItem(p) if p.index < -1 => {
                    let reason = format!("Invalid selectedItemIndex: {}", p.index);
                    self.kick(conn, literal(&reason));
                }
                other => events.push(HostEvent::Packet(conn, Box::new(other))),
            }
        }
        events.push(HostEvent::InputCredits(credits));
        false
    }

    /// `handleClientTickEnd`'s movement reset (`ServerGamePacketListenerImpl.java:2256`),
    /// applied by the game when it reaches the queued [`HostEvent::TickEnd`]: after the
    /// `MoveVehicle` packets queued before it, so a rider's move of the tick is kept and
    /// only a tick with no move of either zeroes the known movement. A guest that left
    /// mid-drain has nothing to reset.
    /// `known` is the event's: what a player on foot ended the tick with, which a move since keeps
    /// from being set.
    pub fn client_tick_end(&mut self, conn: u32, known: Option<TickMovement>) {
        let Some(i) = self.guests.connection_index(conn) else {
            return;
        };
        self.guests.update(i, |g| {
            // One that got on a vehicle in that tick and moved it ends the tick of that move too.
            let end = known.filter(|_| g.vehicle.is_none() || !g.movement_this_tick);
            let end = end.unwrap_or_else(|| g.end_movement_tick());
            g.leave_movement_tick(end);
            g.anticheat.handled_ticks += 1;
        });
    }

    /// ServerGamePacketListenerImpl.handleMovePlayer.
    fn move_player(
        &mut self,
        i: usize,
        pos: Option<[f64; 3]>,
        rot: Option<(f32, f32)>,
        flags: u8,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) {
        let shape = (pos.is_some(), rot.is_some());
        let conn = self.guests[i].conn;
        // containsInvalidValues, on the packet's values (0 where it has none).
        let (yaw, pitch) = rot.unwrap_or_default();
        if pos.is_some_and(|p| p.iter().any(|v| v.is_nan()))
            || !yaw.is_finite()
            || !pitch.is_finite()
        {
            self.kick(conn, invalid_movement());
            return;
        }
        // A position sent before a server displacement was seen is still in the old
        // coordinate frame. Rotation-only/status reports already use the current position.
        if self.guests[i].displacement_expired(self.ticks) {
            // A missing echo leaves the coordinate frame ambiguous. Resynchronize
            // rather than applying the same translation to reports indefinitely.
            self.resend_teleport(i, None);
            return;
        }
        let pos = pos.map(|p| self.guests[i].rebase_player_position(p));
        if self.anticheat.is_some() {
            self.anticheat_moved(i, pos, rot, flags);
            self.anticheat_rotation(i, rot, events);
        }
        let repeated = self.guests.update(i, |g| {
            if pos.is_some() {
                if g.position_this_tick {
                    return true;
                }
                g.position_this_tick = true;
            }
            false
        });
        if repeated {
            self.kick(conn, invalid_movement());
            return;
        }
        let g = &self.guests[i];
        // handleMovePlayer: nothing moves before the client has loaded.
        if g.landing || !g.client_loaded() {
            return;
        }
        // updateAwaitingTeleport: moves wait for the client to accept the
        // teleport, which is sent again after 20 ticks without an answer.
        // Never rotate `teleport_counter` while a causal post-teleport ping barrier
        // or congestion/RTT fallback shows the prior teleport has not round-tripped yet.
        if let Some((_, at)) = g.awaiting_teleport {
            if self.teleport_resend_due(g) {
                let claim = pos.unwrap_or(g.position);
                self.note_pullback(i, Cause::Unanswered, at, claim, ctx);
                self.resend_teleport(i, Some(at));
            }
            return self.snap_rotation(i, rot);
        }
        let to = pos.unwrap_or(g.position);
        let rot = rot.unwrap_or((g.yaw, g.pitch));
        self.position_change(i, to, rot, flags, shape, Hearing::Heard, ctx, events);
    }

    /// Whether an unanswered `awaiting_teleport` should be resent with a new id.
    ///
    /// Vanilla resends after 20 ticks, which assumes low latency. Over FIFO TCP, rotating
    /// `teleport_counter` before the client has processed the prior `PlayerPosition` drops its
    /// eventual `AcceptTeleportation` and livelocks the player frozen in place.
    fn teleport_resend_due(&self, g: &Guest) -> bool {
        let elapsed = self.ticks.saturating_sub(g.teleport_tick);
        if elapsed <= 20 {
            return false;
        }
        // Causal FIFO TCP barrier: when tick-end pings are active, `teleport_barrier_ping` is
        // the first `Ping` queued strictly after the pending `PlayerPosition`. Both vanilla and
        // Horizon clients answer `Ping` on the main thread in packet order after `PlayerPosition`:
        // - If the client has not answered that ping yet, the teleport is still in transit/queued.
        // - Once the client has answered at or past `barrier` without confirming the teleport,
        //   vanilla's 20-tick resend fires normally.
        if let Some(barrier) = g.teleport_barrier_ping
            && let Some(record) = g.record.as_deref()
            && record.last_pinged().is_some_and(|p| p >= barrier)
        {
            return record.seen().is_some_and(|seen| seen >= barrier);
        }
        // Fallback when no post-teleport ping barrier is active (anticheat/recording disabled,
        // region clock handover, or tests driving `Record` directly): extend the 20-tick timer
        // to cover observed unanswered-ping backlog, measured KeepAlive RTT, and queued outbound
        // bytes without a low cap that would re-trigger livelock during multi-second stalls.
        let unanswered = g.record.as_deref().map_or(0, |r| r.unanswered());
        let pending = g.sender.pending.load(std::sync::atomic::Ordering::Relaxed);
        let rtt_ms = g.latency.load(std::sync::atomic::Ordering::Relaxed).max(0) as u64;
        let mut wait = 20u64;
        if unanswered > 10 {
            wait = wait.max(unanswered.saturating_add(15));
        }
        if rtt_ms > 500 {
            let rtt_ticks = rtt_ms.saturating_add(49) / 50;
            wait = wait.max(rtt_ticks.saturating_mul(2).saturating_add(20));
        }
        if pending >= 64 << 10 {
            let drain_ticks = (pending as u64 / 800).max(60);
            wait = wait.max(drain_ticks);
        }
        elapsed > wait
    }

    /// `handleMovePlayer` while a teleport awaits its accept (`updateAwaitingTeleport`): the move's
    /// position is ignored, its turn is not: `absSnapRotationTo(Mth.wrapDegrees(yRot),
    /// Mth.wrapDegrees(xRot))`, which clamps the pitch to 90 degrees either way. A move without a
    /// turn carries the player's own, so it changes nothing. `handleUseItem` turns the player the
    /// same way. A value that isn't finite is dropped and the old one kept, as
    /// `Entity.setYRot`/`setXRot` do.
    pub fn snap_rotation(&mut self, i: usize, rot: Option<(f32, f32)>) {
        if let Some((yaw, pitch)) = rot {
            self.guests.update(i, |g| {
                if yaw.is_finite() {
                    g.yaw = wrap_degrees(yaw);
                }
                if pitch.is_finite() {
                    g.pitch = wrap_degrees(pitch).clamp(-90.0, 90.0);
                }
            });
        }
    }

    /// ServerGamePacketListenerImpl.handlePlayerPositionChange.
    fn position_change(
        &mut self,
        i: usize,
        to: [f64; 3],
        (yaw, pitch): (f32, f32),
        flags: u8,
        (has_position, has_rotation): (bool, bool),
        hearing: Hearing,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) {
        let (frozen, (check, elytra_check)) = (self.ticking.1, self.movement_checks);
        let loop_context = &self.loop_context;
        let to = [
            to[0].clamp(-3.0E7, 3.0E7),
            to[1].clamp(-2.0E7, 2.0E7),
            to[2].clamp(-3.0E7, 3.0E7),
        ];
        let (yaw, pitch) = (wrap_degrees(yaw), wrap_degrees(pitch));
        let begin = self.guests.update(i, |g| {
            let owner = self.singleplayer_owner == Some(g.uuid);
            // A passenger only turns: its vehicle carries it (absSnapTo where it is).
            if g.vehicle.is_some() {
                (g.yaw, g.pitch) = (yaw, pitch);
                g.release_tickets();
                return std::ops::ControlFlow::Break((false, None));
            }
            let d = [0, 1, 2].map(|k| to[k] - g.first_good[k]);
            let moved = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            // A launch's look is the one its own move, the first after the release, came with, as
            // the replay takes it.
            if let Some(launch) = g.riptide_launch.as_mut()
                && launch.look.is_none()
            {
                launch.look = Some(crate::lan::prediction::launch::view(yaw, pitch));
            }
            if g.sleeping {
                if moved > 1.0 {
                    (g.yaw, g.pitch) = (yaw, pitch);
                    return std::ops::ControlFlow::Break((true, None));
                }
                return std::ops::ControlFlow::Break((false, None));
            }
            // TickRateManager.runsNormally: not frozen (a frozen game's steps
            // are not counted either; Horizon's hub does not see them).
            if !frozen {
                g.received_moves += 1;
                let mut packets = g.received_moves - g.known_moves;
                if packets > 5 {
                    packets = 1;
                }
                // shouldCheckPlayerMovement (never the single-player owner).
                if !owner && check && (!g.fall_flying || elytra_check) {
                    let limit = if g.fall_flying { 300.0 } else { 100.0 };
                    // `movedDist - expectedDist` (getDeltaMovement): the velocity
                    // the server last simulated for the guest is expected
                    // movement, not a violation — a landing glide keeps its speed.
                    let expected = g.motion.as_ref().map_or(0.0, |m| {
                        let v = m.velocity;
                        v.x * v.x + v.y * v.y + v.z * v.z
                    });
                    // `player_move_check` is not asked for a spectator, whom the collision
                    // checks never refuse either.
                    if moved - expected > limit * f64::from(packets)
                        && (g.spectator()
                            || !crate::move_gate::move_check_allowed(
                                loop_context,
                                g.uuid,
                                &g.name,
                                mod_api::MoveFail::TooQuickly,
                            ))
                    {
                        events.push(HostEvent::Warn(format!(
                            "{} moved too quickly! {},{},{}",
                            g.name,
                            horizon_core::java_number::double_to_string(d[0]),
                            horizon_core::java_number::double_to_string(d[1]),
                            horizon_core::java_number::double_to_string(d[2])
                        )));
                        // A client this far behind the pings hears the server late and sends
                        // its moves in a heap: vanilla still sends it back, but it is no
                        // teleport, as long as the replay still has backlog ticks to excuse
                        // ([`prediction::LAG_PINGS`], [`prediction::LAG_COST`]).
                        use crate::lan::prediction::{LAG_COST, LAG_PINGS};
                        let lagging = g.pings.lock().is_ok_and(|p| p.len() as u64 >= LAG_PINGS)
                            && g.replay
                                .as_deref()
                                .is_some_and(|r| r.lag_credit >= LAG_COST);
                        let post_tp_lag = g.loading || lagging;
                        // A Riptide launch the packets told of goes this far when its ticks
                        // are heard together: vanilla's limit still sends it back, but where it
                        // went the way the launch takes it, it is no jump that no one can make.
                        let launched = g
                            .riptide_launch
                            .zip(g.record.as_deref())
                            .is_some_and(|(l, r)| l.explains(r.ended(), to));
                        let blatant = if post_tp_lag || launched {
                            None
                        } else {
                            blatant_moved_too_quickly(d, moved - expected, packets, g.fall_flying)
                        };
                        return std::ops::ControlFlow::Break((true, blatant));
                    }
                }
            }
            std::ops::ControlFlow::Continue(g.position)
        });
        let start = match begin {
            std::ops::ControlFlow::Continue(start) => start,
            std::ops::ControlFlow::Break((resend, blatant)) => {
                let handled = blatant
                    .filter(|_| {
                        self.anticheat
                            .as_deref()
                            .is_some_and(|ac| ac.config.runs(horizon_anticheat::Check::Blatant))
                    })
                    .is_some_and(|detail| {
                        let handled =
                            self.flag(i, horizon_anticheat::Check::Blatant, 15.0, &detail, events);
                        // A refused move weighs the most a gross tick does.
                        self.blatant_shadow(i, 1, 5.0);
                        handled
                    });
                if resend && !handled {
                    let cause = if self.guests[i].sleeping {
                        Cause::Sleeping
                    } else {
                        Cause::TooQuickly
                    };
                    let from = self.guests[i].position;
                    self.note_pullback(i, cause, from, to, ctx);
                    self.resend_teleport(i, None);
                }
                return;
            }
        };
        let super::hub::move_collision::MoveCheck {
            wrongly,
            refusal,
            stands,
            vertical_collision,
        } = self.collide_move(i, to, ctx);
        // Walking and a displacement may not commute at a wall. An old-frame
        // report that cannot be rebased legally must not move the server body,
        // but a teleport for it would discard the client's newer prediction.
        let stale_at_obstacle = refusal.is_some()
            && refusal != Some(Cause::Gate)
            && hearing == Hearing::Heard
            && has_position
            && self.guests[i].has_player_displacement();
        if wrongly && !stale_at_obstacle {
            let line = format!("{} moved wrongly!", self.guests[i].name);
            events.push(HostEvent::Warn(line));
        }
        if let Some(cause) = refusal {
            self.guests.update(i, |g| {
                (g.yaw, g.pitch) = (yaw, pitch);
                if stale_at_obstacle {
                    g.head_yaw = yaw;
                }
            });
            if !stale_at_obstacle {
                self.note_pullback(i, cause, start, to, ctx);
                self.resend_teleport(i, Some(start));
            }
            return;
        }
        // The anticheat's `ground`: a claim of the ground with nothing to
        // stand on is dropped (no-fall, walking on water).
        let client_on_ground = flags & 1 != 0;
        let (mut flags, mut corrected, mut again) = (flags, false, false);
        if flags & 1 != 0 && self.anticheat.is_some() {
            use super::anticheat::GroundRefusal;
            match self.anticheat_ground(i, to, stands, ctx, events) {
                Some(GroundRefusal::Dropped) => (flags, corrected) = (flags & !1, true),
                Some(GroundRefusal::Again) => (flags, again) = (flags & !1, true),
                None => {}
            }
        }
        // clientIsFloating, from the move that is accepted: no upward-or-level
        // step onto something, nothing but air around the body, and nothing
        // that lets the player hover (the server's allow-flight, mayfly,
        // levitation, gliding, riptide). A move whose ground claim the anticheat dropped never counts:
        // a false claim ends in the anticheat's own kick, logged and told to the operators, or not at all.
        // One it dropped again without a flag (standing still where one was dropped) counts.
        // Standing on a vanilla-collidable entity is support, not hovering (see
        // `stands_on_solid_entity`), and `[anticheat] lenient_floating` (off by default)
        // additionally spares the Season 3 server's wider supports. Both are asked last,
        // after the blocks: a player the blocks already hold pays no entity scan.
        let hovers = !corrected && ctx.collision.is_some() && {
            let g = &self.guests[i];
            to[1] - g.position[1] >= -0.03125
                && !stands
                && !g.spectator()
                && !self.config.allow_flight
                // Abilities.mayfly, not the game mode: a survival player a mod lets fly hovers too.
                && !g.abilities.may_fly
                && g.effects.get("levitation").is_none()
                && !g.fall_flying
                && !g
                    .motion
                    .as_ref()
                    .is_some_and(|m| m.auto_spin_attack_ticks > 0)
                && self.no_blocks_around(i, to, ctx.world)
                && !self.stands_on_solid_entity(i, to, ctx)
        };
        // Nor does one made where the client can't fall yet (`hover_excused`): it hovers until its
        // level loads or the chunk comes, and floats once the server's deadline passes.
        let hover_excused = hovers && self.hover_excused(&self.guests[i], to);
        let floating = hovers && !hover_excused;
        // A glide's landing as the server sees it, for the prediction replay: a ground claim the
        // server's own collision supports where the gliding player ends up.
        let glide_support =
            flags & 1 != 0 && self.guests[i].fall_flying && self.supported(i, to, ctx);
        // handlePlayerPositionChange: a client that says it is on the ground while the last move
        // the server resolved came down onto nothing is sent the blocks under it again, so a
        // client that missed a block change cannot stand on air for good.
        //
        // A claim the anticheat refused, or one with nothing at all around the body, is a client
        // standing on a block the server doesn't have (a ghost block, from a placement or a break
        // it predicted wrong): it is told at once what is under the spot it claimed, and falls,
        // instead of claiming the ground with every move until a kick. Without the anticheat, as
        // vanilla: a floating claim is told the cells under the player once in 200 ticks.
        if corrected || again || (floating && flags & 1 != 0 && self.anticheat.is_some()) {
            self.send_blocks_under_claim(i, to, corrected || again, ctx);
        } else if flags & 1 != 0 && !self.guests[i].rests_on_ground {
            self.force_send_player_support_blocks(i, ctx);
        }
        let accepted = Accepted {
            to,
            yaw,
            pitch,
            flags,
            stands,
            vertical_collision,
            floating,
            hover_excused,
            glide_support,
            on_ground: client_on_ground,
            has_position,
            has_rotation,
        };
        self.accept_move(i, accepted, hearing, events);
    }

    /// `ServerGamePacketListenerImpl.noBlocksAround`: every block of the
    /// player's box grown by 0.0625 and stretched 0.55 down is air. Vanilla
    /// loads a chunk it reads; a chunk not loaded here yet (a player's first
    /// move after joining, before the spawn chunks are generated) is not
    /// known to be air, so it never makes the player float.
    fn no_blocks_around(&self, i: usize, at: [f64; 3], world: &World) -> bool {
        let d = self.guests[i].dimensions();
        let half = f64::from(d.width) / 2.0 + 0.0625;
        let lo = [at[0] - half, at[1] - 0.0625 - 0.55, at[2] - half];
        let hi = [
            at[0] + half,
            at[1] + f64::from(d.height) + 0.0625,
            at[2] + half,
        ];
        no_blocks_in(world, lo, hi, &self.encoder)
    }

    /// Whether a solid stand-on entity supports a player whose feet are at `at`: vanilla's
    /// own supports always (below), and `[anticheat] lenient_floating`'s wider reach too
    /// when that option is on. Asked only for a move that would otherwise hover over air
    /// (`position_change`), so the common case pays nothing.
    ///
    /// Vanilla's `Entity.move` collides with `getEntityCollisions` before `clientIsFloating`
    /// is evaluated, and its server tick drops a standing player onto the entity again
    /// (`verticalCollisionBelow` before the next move), so standing still on one never
    /// floats. `Hub::collide`'s `stands` sees only a downward step of this move, which a
    /// still player does not send; support at the destination is the same fact.
    fn stands_on_solid_entity(&self, i: usize, at: [f64; 3], ctx: &TickCtx) -> bool {
        if self.mod_box_supports(&self.guests[i], at) {
            return true;
        }
        let width = self.guests[i].dimensions().width;
        !ctx.entities.is_empty()
            && (ctx
                .entities
                .iter()
                .any(|e| vanilla_solid_entity_supports_feet(e, at, width))
                || (self
                    .anticheat
                    .as_ref()
                    .is_some_and(|ac| ac.config.lenient_floating)
                    && ctx
                        .entities
                        .iter()
                        .any(|e| solid_entity_supports_feet(e, at, width))))
    }

    /// `ServerGamePacketListenerImpl.forceSendPlayerSupportBlocks`: the blocks just under the
    /// player's box, at the box's four corners a hundred-thousandth below its floor, each once.
    /// A client whose block below went missing without it noticing keeps standing on that block
    /// on the server, so the server tells it what is there (`ClientboundBlockUpdatePacket`, and
    /// the block entity's update tag where it has one, `BlockEntity.getUpdatePacket`). No more
    /// than once every 200 ticks of the connection, so a client that stands on air for good is
    /// not sent four packets four times a second.
    fn force_send_player_support_blocks(&mut self, i: usize, ctx: &TickCtx) {
        let tick = self.ticks.saturating_sub(self.guests[i].joined_tick);
        if tick < self.guests[i].support_blocks_sent.saturating_add(200) {
            return;
        }
        {
            let value = tick;
            self.guests
                .update(i, |guest| guest.support_blocks_sent = value);
        }
        let cells = self.support_cells(i, self.guests[i].position);
        self.send_support_cells(self.guests[i].conn, cells.as_slice(), ctx);
    }

    /// ServerGamePacketListenerImpl.tick: the actions handled since the last tick are
    /// acknowledged after the block changes they made were sent, so a client's predicted
    /// blocks settle on the server's states.
    ///
    /// A client that predicted a break dropped the block's block entity with it, and ignores
    /// block entity data until the acknowledgement puts the block back, with a new, empty one.
    /// So a refused break's block entity goes out again here, after the acknowledgement, and its
    /// synced attachments with the next `flush_attachment_sync`. NeoForge's
    /// client asks `onDestroyedByPlayer` itself and never predicts such a break; ours can't.
    pub(super) fn send_acknowledgements(&mut self, world: &World) {
        let mut snapshots = Vec::new();
        for g in self.guests.iter().filter(|g| self.here(g)) {
            let sequence = g.ack_up_to.replace(-1);
            if sequence >= 0 {
                g.send(&C::BlockChangedAck(play::BlockChangedAck { sequence }));
            }
            for (level, pos) in g.corrected_blocks.take() {
                if g.placed_in(&level)
                    && let Some(data) = self.corrected_block_entity(g, world, pos)
                {
                    g.send(&data);
                    queue_snapshots(&mut snapshots, g.uuid, [Holder::BlockEntity(pos)]);
                }
            }
        }
        self.attachment_snapshots.append(&mut snapshots);
    }

    /// Acknowledge a block interaction (ClientboundBlockChangedAckPacket).
    /// ServerGamePacketListenerImpl.ackBlockChangesUpTo: sent with the next tick's block
    /// changes (`tick`).
    pub fn ack(&self, conn: u32, sequence: i32) {
        if sequence >= 0
            && let Some(g) = self.guest(conn)
        {
            g.ack_up_to.set(g.ack_up_to.get().max(sequence));
        }
    }

    /// Set a guest's game mode and tell everyone (ServerPlayer.setGameMode).
    pub fn set_game_mode(
        &mut self,
        conn: u32,
        mode: i32,
        world: &World,
        collision: Option<&BlockCollisionRegistry>,
    ) {
        let Some(uuid) = self
            .update_guest(conn, |g| {
                let was_spectator = g.spectator();
                g.change_game_mode(mode);
                // Leaving spectator (`ServerPlayer.setGameMode`): the worn
                // armor's location-changed effects run on the next tick even
                // in the same block on the ground.
                if was_spectator && !g.spectator() {
                    g.force_location_effects = true;
                }
                // GameType.updatePlayerAbilities: the mode's flags, on the abilities
                // the fork keeps them in (spectator flies, creative keeps what it had).
                g.abilities.update_for_mode(mode);
                // ServerPlayerGameMode.changeGameModeForPlayer: a player left flying
                // by the change lands when the ground is within a block.
                if !g.spectator()
                    && g.abilities.flying
                    && let Some(binding) = collision
                {
                    let mut scene = SceneCollisions {
                        world,
                        binding,
                        subject: None,
                    };
                    if in_range_of_ground(&mut scene, g.bounds()) {
                        g.abilities.flying = false;
                    }
                }
                let uuid = g.uuid;
                g.send(&C::GameEvent(play::GameEvent {
                    event: game_event::CHANGE_GAME_MODE,
                    param: mode as f32,
                }));
                g.send(&g.abilities_packet());
                g.participates_online().then_some(uuid)
            })
            .flatten()
        else {
            return;
        };
        self.broadcast_tab(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 4,
            entries: vec![play::PlayerInfo {
                uuid,
                game_mode: Some(mode),
                ..Default::default()
            }],
        }));
    }

    /// A player's nickname changed (None: their name again): kept for chat,
    /// and the Tab list shows it (PlayerInfo UPDATE_DISPLAY_NAME for
    /// everyone).
    /// Paper's `hidePlayer` then `showPlayer` for every other player (as
    /// SkinsRestorer refreshes a skin): the next tick takes the player out of
    /// their Tab lists and worlds (`sync_tab_lists`, the entity tracker), the one
    /// after brings them back with their profile as it is then. A level a mod
    /// hid them at is kept.
    pub fn refresh_player(&mut self, uuid: u128) {
        if let Some(pending) = self.refreshing.iter_mut().find(|r| r.0 == uuid) {
            pending.1 = self.ticks;
            return;
        }
        self.refreshing.push((uuid, self.ticks));
    }

    /// Sends the placed player their own list entry again (`PlayerInfoRemove`, then an add with the
    /// profile as it is now), so their client takes their own skin from the new properties. False
    /// when no placed, online guest has `uuid`.
    pub fn resend_own_profile(&mut self, uuid: u128) -> bool {
        let Some(i) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.placed && g.participates_online())
        else {
            return false;
        };
        let g = &self.guests[i];
        let add = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries: vec![self.player_info(
                uuid,
                &g.name,
                g.game_mode,
                g.latency.load(Ordering::Relaxed),
            )],
        });
        let remove = C::PlayerInfoRemove(play::PlayerInfoRemove { uuids: vec![uuid] });
        self.guests.update(i, |g| {
            g.send(&remove);
            g.send(&add);
        });
        true
    }

    /// SkinsRestorer's refresh of the player's own view (Paper: a respawn into the same level, then the
    /// position, abilities, inventory and health again), so the client builds its own player again with the
    /// skin of the list entry sent just before (`resend_own_profile`) instead of only after a death. The
    /// level, chunks and entity stay: `KEEP_ALL_DATA`, as a level change sends it. False for a player who
    /// is not placed and online.
    pub fn resend_own_respawn(&mut self, uuid: u128, sea_level: i32) -> bool {
        let Some(i) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.placed && g.participates_online())
        else {
            return false;
        };
        // A player still joining (their client has not reported its level loaded) builds its own player
        // from the list entry sent just before: a Respawn now would drop the chunks it is loading and leave
        // it at "Loading terrain" for good.
        if !self.guests[i].client_loaded() {
            return true;
        }
        // The guest's own level, not the one the hub follows now: they may be in the Nether while the
        // Overworld is being ticked.
        let level = self.guests[i].dimension.as_str().to_owned();
        let info = self.spawn_info_in(i, &level, 0, sea_level);
        // The client closes its container in `handleRespawn`, as `respawn` and `change_level` close theirs.
        self.close_container_for(i);
        self.guests.update(i, |g| {
            // The client drops its chunk cache on a Respawn: what it was sent is sent again
            // (`PlayerList.respawn` makes a new ServerPlayer with a new chunk sender).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            // `Tracker::clear` sends nothing, and a same-level respawn keeps the client's entities: they are
            // removed first (as `respawn_with` does), so one that vanishes before the next tracking pass is
            // not left standing on the client.
            for id in g.tracker.ids() {
                g.send(&C::RemoveEntities(play::RemoveEntities { ids: vec![id] }));
            }
            g.tracker.clear();
            // The client drops every world it viewed on a Respawn that is no travel into one of them
            // (`enter_respawn_level`): the server forgets them too, and opens again what the areas ask.
            g.viewed.forget_views();
            g.center = None;
            g.center_sent = None;
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                keep: 3,
            }));
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
        });
        self.resend_teleport(i, None);
        self.guests[i].send(&C::GameEvent(play::GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        }));
        let g = &self.guests[i];
        g.send(&g.abilities_packet());
        self.send_inventory(i);
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.send_active_effects(i);
        self.guests.update(i, |g| {
            // The client's new player starts from the defaults: health, experience and the rest follow.
            g.sent_health = None;
            g.reset_sent_exhaustion();
            g.sent_xp = None;
            g.sent_score = 0;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            // `PlayerList.respawn` sends the post effects: the new client player starts without them.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
        });
        // The remove and the Respawn dropped the client's player and level attachments: they are queued again, as
        // `send_level_info` does for the other respawn paths.
        if self.sync_attachments {
            let uuid = self.guests[i].uuid;
            queue_snapshots(
                &mut self.attachment_snapshots,
                uuid,
                [Holder::Level, Holder::Player(uuid)],
            );
        }
        // `PlayerList.respawn` ends with `sendPlayerPermissionLevel`: the new client player has no operator level
        // yet (the command tree follows from the caller, which asks the permission nodes).
        self.send_level_event(i);
        true
    }

    /// The level the placed, online guest `uuid` is in (`Guest::dimension`), which may not be the one
    /// the hub follows now.
    pub fn guest_level(&self, uuid: u128) -> Option<String> {
        self.guests
            .iter()
            .find(|g| g.uuid == uuid && g.placed && g.participates_online())
            .map(|g| g.dimension.as_str().to_owned())
    }

    /// The permission level of the player `uuid`: the one a connected guest's record holds (also
    /// before they are placed), else what the server would give them now. A connectionless fake player
    /// of a mod holds level 0 whatever its UUID's operator level is, so it does not answer: a real login
    /// of that UUID gets the default.
    pub fn permission_of(&self, uuid: u128) -> u8 {
        self.guests
            .iter()
            .find(|g| g.uuid == uuid && g.participates_online())
            .map_or_else(|| self.default_permission(uuid), |g| g.permission)
    }

    /// The level `tracker_hidden` gives a player being sent again (`refresh_player`): out of every
    /// viewer's world, a viewer a permission node grants included.
    pub const REFRESH_HIDDEN: u8 = u8::MAX;

    /// The level a player hidden by a permission node is hidden at (the game's `player_hide_node`):
    /// no operator level reaches it, and each viewer the node grants sees the player anyway.
    pub const NODE_HIDDEN: u8 = u8::MAX - 1;

    /// The permission level the entity tracker hides a player from: everyone's while the player is
    /// being sent again (`refresh_player`, so watching clients get the removal and the respawn around the
    /// profile update), else the level a mod hid them at.
    pub fn tracker_hidden(&self, uuid: u128) -> Option<u8> {
        if self.refresh_pending(uuid) {
            return Some(Self::REFRESH_HIDDEN);
        }
        self.hidden.get(&uuid).copied()
    }
    /// The profile properties the player list gives the guest at `i` now: those it logged in with, or for
    /// the integrated server's owner the signed-in account's once fetched, with a mod's overrides by name.
    pub fn listed_profile_properties(
        &self,
        i: usize,
    ) -> Vec<horizon_protocol::packets::login::Property> {
        let g = &self.guests[i];
        listed_properties(
            &g.properties,
            &g.profile_overrides,
            self.singleplayer_owner == Some(g.uuid),
            self.lan.shared.config.owner_profile.as_deref(),
        )
    }

    /// Shows the players `refresh_player` took out of the lists a whole tick ago again, at the level a mod
    /// hides them at (or to everyone): the refresh never touched that level.
    pub fn end_refreshes(&mut self) {
        let ticks = self.ticks;
        self.refreshing.retain(|r| r.1 + 1 >= ticks);
    }

    pub fn set_nickname(&mut self, uuid: u128, nickname: Option<String>) {
        let shared = nickname.clone();
        self.lan
            .shared
            .change_names(self.hub_number, uuid, |n| match shared {
                Some(s) => {
                    n.nicknames.insert(uuid, s);
                }
                None => {
                    n.nicknames.remove(&uuid);
                }
            });
        match nickname {
            Some(n) => self.nicknames.insert(uuid, n),
            None => self.nicknames.remove(&uuid),
        };
        let Some(name) = self.online_name(uuid) else {
            return;
        };
        self.send_display_name(uuid, &name, true);
    }

    /// The name of a player on the server: one of this hub's, or one another hub holds (the shared roster).
    pub fn online_name(&self, uuid: u128) -> Option<String> {
        if let Some(g) = self.guests.find_by_uuid(uuid, |g| g.participates_online()) {
            return Some(g.name.clone());
        }
        self.far_player(uuid).map(|f| f.name)
    }

    /// A player another hub holds (a resident region's, or the server's for a region's hub), as the shared roster
    /// last had them. None for one of this hub's, and with regions off.
    pub fn far_player(&self, uuid: u128) -> Option<super::FarPlayer> {
        self.lan
            .shared
            .roster_far(|c| self.guest(c).is_some(), |e| e.uuid == uuid)
    }

    /// [`Self::far_player`] by entity id.
    pub fn far_player_by_entity(&self, entity_id: u32) -> Option<super::FarPlayer> {
        self.lan
            .shared
            .roster_far(|c| self.guest(c).is_some(), |e| e.entity_id == entity_id)
    }

    /// [`Self::far_player`] by name, in any case.
    pub fn far_player_named(&self, name: &str) -> Option<super::FarPlayer> {
        self.lan.shared.roster_far(
            |c| self.guest(c).is_some(),
            |e| e.name.eq_ignore_ascii_case(name),
        )
    }

    /// Every player the other hubs hold.
    pub fn far_players(&self) -> Vec<super::FarPlayer> {
        self.lan.shared.roster_far_all(|c| self.guest(c).is_some())
    }

    /// Visit `(entity_id, uuid)` of every player the other hubs hold without cloning [`super::FarPlayer`].
    pub fn for_each_far_player_id(&self, visit: impl FnMut(u32, u128)) {
        self.lan
            .shared
            .roster_far_ids(|c| self.guest(c).is_some(), visit);
    }

    /// Hides `uuid` from the players below `level` (None: shows them again), for every hub of the server: this
    /// hub's lists follow at its tick (`sync_tab_lists`), the others' at theirs (`sync_shared_names`).
    /// Replaces any permission-node hide on `uuid` across every hub.
    pub fn set_hidden(&mut self, uuid: u128, level: Option<u8>) {
        self.lan.shared.change_names(self.hub_number, uuid, |n| {
            n.node_hidden.remove(&uuid);
            match level {
                Some(l) => {
                    n.hidden.insert(uuid, l);
                }
                None => {
                    n.hidden.remove(&uuid);
                }
            }
        });
        self.node_hidden.remove(&uuid);
        match level {
            Some(level) => self.hidden.insert(uuid, level),
            None => self.hidden.remove(&uuid),
        };
    }

    /// Hides `uuid` behind a permission node (`Some(node)` at [`Self::NODE_HIDDEN`]) or clears a
    /// node hide (`None`, leaving any plain level hide from [`Self::set_hidden`] intact), for
    /// every hub of the server.
    pub fn set_node_hidden(&mut self, uuid: u128, node: Option<mod_api::PermissionNode>) -> bool {
        match node {
            Some(node) => {
                let shared_node = node.clone();
                self.lan.shared.change_names(self.hub_number, uuid, |n| {
                    n.hidden.insert(uuid, Self::NODE_HIDDEN);
                    n.node_hidden.insert(uuid, shared_node);
                });
                self.hidden.insert(uuid, Self::NODE_HIDDEN);
                self.take_node(uuid, node);
                true
            }
            None => {
                // Pull any node hide another hub set earlier in this tick before checking.
                self.node_sight_dirty |= self.sync_shared_names();
                // Only a node hide is cleared: a level a mod set with `player_hide` is its own.
                if self.node_hidden.remove(&uuid).is_some() {
                    if self.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN) {
                        self.hidden.remove(&uuid);
                    }
                    self.lan.shared.change_names(self.hub_number, uuid, |n| {
                        if n.node_hidden.remove(&uuid).is_some()
                            && n.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN)
                        {
                            n.hidden.remove(&uuid);
                        }
                    });
                    true
                } else {
                    false
                }
            }
        }
    }

    /// `uuid` is hidden by `node` now: grants for another node are void until they are asked again.
    fn take_node(&mut self, uuid: u128, node: mod_api::PermissionNode) {
        if self.node_hidden.get(&uuid) != Some(&node) {
            self.guests.update_where(
                |g| g.tracker.sees_hidden(uuid),
                |g| g.tracker.forget_node_grant(uuid),
            );
            self.node_hidden.insert(uuid, node);
        }
    }

    /// Whether a shared `node_hidden` change was synced since the last
    /// [`Self::take_node_sight_dirty`].
    pub fn node_sight_dirty(&self) -> bool {
        self.node_sight_dirty
    }

    /// Returns and clears whether a shared `node_hidden` change requires refreshing local viewers'
    /// `sees_hidden` sets (`Game::refresh_node_sight`).
    pub fn take_node_sight_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.node_sight_dirty, false)
    }

    /// Clears every node hide kept on this hub (when the server closes its permission service).
    pub fn clear_node_hidden(&mut self) {
        self.node_sight_dirty |= self.sync_shared_names();
        let uuids: Vec<u128> = self.node_hidden.keys().copied().collect();
        for uuid in uuids {
            if self.node_hidden.remove(&uuid).is_some() {
                self.node_sight_dirty = true;
                if self.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN) {
                    self.hidden.remove(&uuid);
                }
                self.lan.shared.change_names(self.hub_number, uuid, |n| {
                    if n.node_hidden.remove(&uuid).is_some()
                        && n.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN)
                    {
                        n.hidden.remove(&uuid);
                    }
                });
            }
        }
    }

    /// Takes in the nicknames, Tab list names, hides and node hides another hub of the server set
    /// since this one last looked (`Shared::names_since`), and tells this hub's players: a new
    /// name in their lists at once, a hide or a show by `sync_tab_lists`. Returns whether
    /// `node_hidden` changed (so the game refreshes local viewers' `sees_hidden` sets before
    /// `sync_tab_lists` sends player-list updates). A load of an atomic while nothing changed, so
    /// with regions off it costs nothing.
    pub fn sync_shared_names(&mut self) -> bool {
        let shared = Arc::clone(&self.lan.shared);
        if shared.names_revision() == self.names_seen {
            return false;
        }
        let local: Vec<u128> = self
            .nicknames
            .keys()
            .chain(self.list_names.keys())
            .chain(self.hidden.keys())
            .chain(self.node_hidden.keys())
            .copied()
            .collect();
        type Entry = (
            u128,
            Option<String>,
            Option<crate::text::Text>,
            Option<u8>,
            Option<mod_api::PermissionNode>,
        );
        let (changed, now): (Vec<Entry>, u64) =
            shared.names_since(self.hub_number, self.names_seen, |names, since| {
                let mut players: Vec<u128> = match since {
                    super::NamesSince::Nothing => Vec::new(),
                    super::NamesSince::Players(p) => p,
                    super::NamesSince::All => names
                        .nicknames
                        .keys()
                        .chain(names.list_names.keys())
                        .chain(names.hidden.keys())
                        .chain(names.node_hidden.keys())
                        .copied()
                        .chain(local)
                        .collect(),
                };
                players.sort_unstable();
                players.dedup();
                players
                    .into_iter()
                    .map(|u| {
                        (
                            u,
                            names.nicknames.get(&u).cloned(),
                            names.list_names.get(&u).cloned(),
                            names.hidden.get(&u).copied(),
                            names.node_hidden.get(&u).cloned(),
                        )
                    })
                    .collect()
            });
        self.names_seen = now;
        let mut node_hidden_changed = false;
        for (uuid, nickname, list_name, hidden, node_hidden) in changed {
            let shown = (self.nicknames.get(&uuid), self.list_names.get(&uuid))
                != (nickname.as_ref(), list_name.as_ref());
            match nickname {
                Some(n) => self.nicknames.insert(uuid, n),
                None => self.nicknames.remove(&uuid),
            };
            match list_name {
                Some(n) => self.list_names.insert(uuid, n),
                None => self.list_names.remove(&uuid),
            };
            match hidden {
                Some(l) => self.hidden.insert(uuid, l),
                None => self.hidden.remove(&uuid),
            };
            if self.node_hidden.get(&uuid) != node_hidden.as_ref() {
                node_hidden_changed = true;
                match node_hidden {
                    Some(node) => self.take_node(uuid, node),
                    None => {
                        self.node_hidden.remove(&uuid);
                    }
                }
            }
            // The player's own hub has the last word, for everyone: two hubs may have named them at once.
            let own = self
                .guests
                .find_by_uuid(uuid, |g| g.participates_online())
                .is_some();
            if (shown || own)
                && let Some(name) = self.online_name(uuid)
            {
                self.send_display_name(uuid, &name, own);
            }
        }
        if node_hidden_changed {
            self.node_sight_dirty = true;
        }
        node_hidden_changed
    }

    /// The player's Tab list name as it is now, to this hub's players who list them, and with `far` to
    /// the other hubs'.
    fn send_display_name(&self, uuid: u128, name: &str, far: bool) {
        let update = Self::list_name_update(uuid, self.tab_list_name(uuid, name));
        self.update_tab_entries(&update, far);
    }

    fn list_name_update(uuid: u128, display_name: Option<Tag>) -> play::PlayerInfoUpdate {
        play::PlayerInfoUpdate {
            actions: 0x20,
            entries: vec![play::PlayerInfo {
                uuid,
                display_name: Some(display_name),
                ..Default::default()
            }],
        }
    }

    /// `viewer_entity_spawn`: an `AddEntity` of `kind` (its registry id, `entity_type`) with entity id
    /// `id` at `pos`, to `viewer`'s client alone. False when the viewer has no client or `kind` is not
    /// an entity type. The UUID is the id itself: the entity is not in the level.
    pub fn spawn_viewer_entity(
        &mut self,
        viewer: u128,
        id: u32,
        kind: &str,
        pos: [f64; 3],
    ) -> bool {
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        let (types, sync) = (&mut self.entity_types, &self.sync);
        let Some(kind_id) = entity_type(types, sync, kind) else {
            return false;
        };
        self.guests[index].send(&C::AddEntity(play::AddEntity {
            id: id as i32,
            uuid: u128::from(id),
            kind: kind_id,
            position: pos,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }));
        self.viewer_entities.insert((viewer, id));
        true
    }

    /// `viewer_entity_move`: a `TeleportEntity` of the client-only entity `id` to `pos`, to `viewer`'s
    /// client alone. False when the viewer has no such entity or no client.
    pub fn move_viewer_entity(&mut self, viewer: u128, id: u32, pos: [f64; 3]) -> bool {
        if !self.viewer_entities.contains(&(viewer, id)) {
            return false;
        }
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        self.guests[index].send(&C::TeleportEntity(play::TeleportEntity {
            id: id as i32,
            position: pos,
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
            on_ground: false,
        }));
        true
    }

    /// `viewer_entity_remove`: a `RemoveEntities` of the client-only entity `id`, to `viewer`'s client
    /// alone. False when the viewer has no such entity or no client.
    pub fn remove_viewer_entity(&mut self, viewer: u128, id: u32) -> bool {
        if !self.viewer_entities.remove(&(viewer, id)) {
            return false;
        }
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        self.guests[index].send(&C::RemoveEntities(play::RemoveEntities {
            ids: vec![id as i32],
        }));
        true
    }

    /// `player_set_display_score`: a score under `target`'s name in `viewer`'s client only, in the Tab
    /// list (slot 0) or below the name (slot 2). The client gets one objective per slot, made on the
    /// first score and removed with its last, when the slot goes back to `world`, the world's display
    /// objective for it. False when a player is not online or the slot is neither 0 nor 2.
    pub fn set_display_score(
        &mut self,
        viewer: u128,
        slot: u8,
        target: u128,
        score: Option<i32>,
        world: Option<String>,
    ) -> bool {
        if slot != 0 && slot != 2 {
            return false;
        }
        let Some(index) = self
            .guests
            .iter()
            .position(|g| g.uuid == viewer && g.participates_online())
        else {
            return false;
        };
        let Some(holder) = self.online_name(target) else {
            return false;
        };
        // Commands take only `[A-Za-z0-9_.+-]` in a name, so the space keeps this client-only
        // objective apart from every world objective.
        let objective = format!("horizon slot {slot}");
        let mut packets = Vec::new();
        match score {
            Some(value) => {
                let made = self.guests.update(index, |g| {
                    let made = !g.display_objectives.contains_key(&slot);
                    g.display_objectives
                        .entry(slot)
                        .or_default()
                        .insert(holder.clone());
                    made
                });
                if made {
                    packets.push(C::SetObjective(play::SetObjective {
                        name: objective.clone(),
                        method: 0,
                        display: Some((
                            crate::scoreboard::component_tag(
                                &crate::text::Text::literal("").component(),
                            ),
                            0,
                            None,
                        )),
                    }));
                }
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot: i32::from(slot),
                    objective: objective.clone(),
                }));
                packets.push(C::SetScore(play::SetScore {
                    owner: holder,
                    objective,
                    score: value,
                    display: None,
                    number_format: None,
                }));
            }
            None => {
                packets.push(C::ResetScore(play::ResetScore {
                    owner: holder.clone(),
                    objective: Some(objective.clone()),
                }));
                let emptied = self.guests.update(index, |g| {
                    let emptied = g.display_objectives.get_mut(&slot).is_some_and(|held| {
                        held.remove(&holder);
                        held.is_empty()
                    });
                    if emptied {
                        g.display_objectives.remove(&slot);
                    }
                    emptied
                });
                if emptied {
                    packets.push(C::SetObjective(play::SetObjective {
                        name: objective,
                        method: 1,
                        display: None,
                    }));
                    if let Some(objective) = world {
                        packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                            slot: i32::from(slot),
                            objective,
                        }));
                    }
                }
            }
        }
        for packet in &packets {
            self.guests[index].send(packet);
        }
        true
    }

    /// Paper's `Player.setPlayerListName`: `name` in place of the player's name in the Tab
    /// list (None: the nickname or real name again), sent to everyone at once
    /// (`ClientboundPlayerInfoUpdatePacket` `UPDATE_DISPLAY_NAME`) and kept for a rejoin.
    pub fn set_list_name(&mut self, uuid: u128, name: Option<crate::text::Text>) {
        let shared = name.clone();
        self.lan
            .shared
            .change_names(self.hub_number, uuid, |n| match shared {
                Some(s) => {
                    n.list_names.insert(uuid, s);
                }
                None => {
                    n.list_names.remove(&uuid);
                }
            });
        match name {
            Some(name) => self.list_names.insert(uuid, name),
            None => self.list_names.remove(&uuid),
        };
        let Some(name) = self.online_name(uuid) else {
            return;
        };
        // Also an unchanged name: a mod's format may show it otherwise now.
        self.send_display_name(uuid, &name, true);
    }

    pub fn disconnect_all(&mut self) {
        let reason = translatable("multiplayer.disconnect.server_shutdown", &[]);
        for g in &self.guests {
            g.sender.disconnect(reason.clone());
        }
    }
}

impl Hub {
    pub fn item_name(&self, id: i32) -> Option<std::sync::Arc<str>> {
        self.sync
            .builtin
            .get("minecraft:item")?
            .name(id)
            .map(std::sync::Arc::from)
    }
    pub fn enchantment_name(&self, id: i32) -> Option<String> {
        self.sync
            .dynamic
            .name("minecraft:enchantment", id)
            .map(str::to_owned)
    }
    /// A stack a client sent (`SetCreativeModeSlot`), read with this
    /// server's registries.
    pub fn stack_from_network(
        &mut self,
        gi: usize,
        s: &horizon_protocol::item::Stack,
    ) -> Option<crate::items::ItemStack> {
        let stack = crate::item_sync::creative_stack(
            s,
            &self.sync.builtin,
            &self.sync.dynamic,
            self.encoder.blocks.as_ref(),
        );
        // Vanilla fails in validatedStreamCodec before the handler. Our
        // decoder can reject more, so undo the client's prediction without
        // disconnecting it or treating a failed decode as an empty slot.
        if stack.is_none() && self.guests[gi].creative() {
            self.send_inventory(gi);
        }
        stack
    }

    /// ServerLevel.removePlayerImmediately, then addRespawnedPlayer: the other players
    /// lose the dead player's entity (ServerEntity.removePairing) and are sent the
    /// respawned one as a new entity at the next tick. Their clients would otherwise keep
    /// the dead body, lying down, wherever the player goes.
    pub fn respawned(&mut self, id: i32) {
        self.guests
            .update_all(|g| super::viewed_levels::entities::forget_entity(g, id));
    }

    /// A respawn point whose block is gone or blocked: the respawning player
    /// is sent NO_RESPAWN_BLOCK_AVAILABLE and says
    /// `block.minecraft.spawn.not_valid` in its chat.
    pub fn missing_respawn_block(&self, conn: u32) {
        self.send_to(
            conn,
            &C::GameEvent(play::GameEvent {
                event: game_event::NO_RESPAWN_BLOCK_AVAILABLE,
                param: 0.0,
            }),
        );
    }

    /// The game dropped guest `i`'s replay for a new player: the recorder's window on the old one
    /// ends there.
    fn replay_dropped(&mut self, i: usize) {
        let conn = self.guests[i].conn;
        if let Some(r) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            r.replay_dropped(conn);
        }
    }

    /// PlayerList.respawn: back to `at` with a fresh start. The vanilla client waits on its
    /// level loading screen from the Respawn packet until the level info's "level chunks load
    /// start" event and the chunk under the player, so the packets follow vanilla's order.
    /// `rotation` is the facing a mod's `player_respawn_position` chose; none
    /// is the level's respawn direction.
    pub fn respawn(&mut self, i: usize, at: [f64; 3], rotation: Option<[f32; 2]>, ctx: &TickCtx) {
        self.respawn_with(i, at, rotation, ctx, true);
    }

    // A late acceptance from the old level must neither move the player
    // back nor be mistaken for a second acceptance of the current id.
    fn begin_landing(g: &mut Guest) {
        g.landing = true;
        g.awaiting_teleport = None;
        g.teleport_barrier_ping = None;
        g.teleport_counter = g.teleport_counter.wrapping_add(1) & 0x7FFF_FFFF;
    }

    /// Stage the credits return while the spawn chunks load. Move the tickets
    /// now, but keep the respawn packets together until the search has a final point.
    pub fn begin_credits_respawn(&mut self, i: usize, at: [f64; 3]) {
        self.prepare_respawn(i);
        self.guests.update(i, |g| {
            g.level_entered = self.ticks;
            g.place(at);
            Self::begin_landing(g);
            g.credits_pending = true;
        });
    }

    fn prepare_respawn(&mut self, i: usize) {
        self.close_container_for(i);
        if self.guests[i].replay.is_some() {
            self.replay_dropped(i);
        }
        let id = self.guests.update(i, |g| {
            // The old player leaves its level with its chunks (ChunkMap.removeEntity).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            // A mod's weather and time for the player were the old level's (as `change_level`);
            // a respawn in the same level keeps them.
            if g.dimension != self.config.dimension {
                g.weather_override = None;
                g.time_override = None;
            }
            // PlayerList.respawn: into the level in place (the respawn level).
            g.dimension = self.config.dimension.as_str().into();
            g.clear_player_displacements();
            // A new player: a mod's collision exclusions were the dead one's (arismoko/horizon#3717),
            // and so were the blocks told under its ground claims.
            g.collision_exclusions.clear();
            g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
            // restartClientLoadTimerAfterRespawn: the client loads a whole new level before it
            // reports it loaded. A previous landing hold does not survive respawn.
            g.load_timeout = super::guest::CLIENT_LOADED_TIMEOUT;
            g.loading = true;
            g.landing = false;
            g.tp_held = false;
            // The new player hovers over nothing until its chunks come (a respawn out of the End
            // is no death, which would have ended the floating).
            g.client_is_floating = false;
            g.hover_excused = false;
            g.above_ground_ticks = 0;
            // PlayerList.respawn builds a fresh ServerPlayer, whose collision flags start false.
            g.horizontal_collision = false;
            g.vertical_collision = false;
            g.vertical_collision_below = false;
            if let Some(m) = g.motion.as_deref_mut() {
                m.collision = Default::default();
            }
            // The client's new player uses nothing (ClientPacketListener.handleRespawn): a Riptide
            // charge, its launch and the use the hub heard were the dead one's.
            (g.riptide_charge, g.riptide_launch, g.heard_use) = (None, None, None);
            // Nor does it spin: the replay starts anew at the teleport that places it, without
            // the old player's launch or the old ticks still unplayed. Its backlog credit goes on.
            super::prediction::LagCredit::park(g, self.ticks);
            // ServerLevel.removePlayerImmediately: the dead player's
            // Entity.setRemoved (KILLED) stops its riding; the new player rides
            // nothing.
            g.stop_riding();
            // ServerLevel.removePlayerImmediately: every entity paired with the dead player is
            // removed (ServerEntity.removePairing, one packet each). Its chunks are dropped
            // without ForgetLevelChunk (PlayerChunkSender.dropChunk skips dead players): the
            // client keeps them and they are all sent again.
            for id in g.tracker.ids() {
                g.send(&C::RemoveEntities(play::RemoveEntities { ids: vec![id] }));
            }
            g.tracker.clear();
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            g.far_retry = None;
            g.far_retry_deferred = false;
            g.viewed.forget_views();
            g.entity_id
        });
        self.respawned(id);
    }

    /// `PlayerList.respawn`, with the command tree left out when `send_tree`
    /// is false: the game then asks the permission nodes in the respawn level.
    /// The credits route keeps the player alive: no respawn_anchor_deplete
    /// sound for consuming a charge, nor a dimension teleport's portal event.
    pub fn respawn_with(
        &mut self,
        i: usize,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        ctx: &TickCtx,
        send_tree: bool,
    ) {
        let info = self.spawn_info(i, 0, ctx.sea_level);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Respawn);
        let credits = self.guests[i].credits_pending;
        if !credits {
            self.prepare_respawn(i);
        }
        self.guests.update(i, |g| {
            if credits {
                if g.dimension != self.config.dimension {
                    g.dimension = self.config.dimension.as_str().into();
                    g.weather_override = None;
                    g.time_override = None;
                    g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
                }
                g.level_entered = self.ticks;
                g.credits_pending = false;
                g.landing = false;
                g.load_timeout = super::guest::CLIENT_LOADED_TIMEOUT;
                g.loading = true;
                g.sent_health = None;
                g.reset_sent_exhaustion();
                g.sent_effects.clear();
                g.horizontal_collision = false;
                g.vertical_collision = false;
                g.vertical_collision_below = false;
                if let Some(m) = g.motion.as_deref_mut() {
                    m.collision = Default::default();
                }
            }
            // The client's loading and chunk grace start with the Respawn,
            // not with a possibly long server-side spawn search.
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.unsent_exempt_until = self.ticks + super::guest::ARRIVAL_GRACE;
            // ClientPacketListener.handleRespawn: neither KEEP_ATTRIBUTES nor
            // KEEP_NONE copies entity data. Compare against a fresh player,
            // not the last values published to the previous one (#17123).
            g.sent_bed = None;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            g.sent_shared = 0;
            g.sent_pose = crate::pose::Pose::Standing;
            g.sent_main_hand = 1;
            g.sent_skin = 0;
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            g.sent_score = 0;
            // ServerPlayer.restoreFrom: the game mode again (onUpdateAbilities).
            g.send(&g.abilities_packet());
        });
        if credits {
            // restoreFrom adds each copied effect to the new player.
            self.sync_effects(i);
        }
        self.guests.update(i, |g| {
            // The new player faces the level's respawn direction (snapTo), or
            // the one its TeleportTransition carries.
            [g.yaw, g.pitch] = rotation.unwrap_or(ctx.spawn_angle);
            g.body_yaw = 0.0;
            g.place(at);
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                // KEEP_ATTRIBUTES only, not a portal's KEEP_ALL_DATA.
                keep: i8::from(credits),
            }));
            // ClientPacketListener.handleRespawn without KEEP_ENTITY_DATA: the client's new player
            // starts with wasSprinting false. (A level change keeps it: the new player sprints on, or
            // says STOP.)
            g.client_sprinting = false;
            // It holds no key either (`LocalPlayer.lastSentInput`, `ServerPlayer.lastClientInput`), and reports
            // its keys only when they differ from none.
            g.input = 0;
            if !credits {
                g.effects = Default::default();
                g.sent_effects.clear();
            }
            g.center = None;
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            g.far_retry = None;
            g.far_retry_deferred = false;
            g.tracker.clear();
        });
        self.resend_teleport(i, None);
        let spawn = self.default_spawn(ctx.spawn_dimension, ctx.spawn, ctx.spawn_angle);
        self.guests.update(i, |g| {
            g.send(&spawn);
            g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
                difficulty: ctx.difficulty,
                locked: ctx.difficulty_locked,
            }));
            let xp = (g.xp_progress, g.xp_level, g.xp_total);
            g.send(&C::SetExperience(play::SetExperience {
                progress: xp.0,
                level: xp.1,
                total: xp.2,
            }));
            g.sent_xp = (!credits).then_some(xp);
        });
        if credits {
            self.send_active_effects(i);
        }
        self.guests.update(i, |g| {
            // ServerPlayer.sendPostEffects.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
        });
        self.send_level_info(i, ctx, true);
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        // ServerLevel.addRespawnedPlayer: the chunk tracking starts again at the player; a mod's
        // view centre ends with the player it was set for.
        self.guests.update(i, |g| {
            g.view_center = None;
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center = None;
            g.center_sent = Some((cx, cz));
            // ServerPlayer.initInventoryMenu.
        });
        self.send_inventory(i);
    }

    /// The level the players are in: the server holds one at a time, and the
    /// hub's packets name it.
    pub fn set_dimension(&mut self, dimension: &str) {
        if self.config.dimension == dimension {
            return;
        }
        // What this level's players were told stays with it.
        let leaving = LevelSync {
            last_clock: self.last_clock,
            last_rate: self.last_rate,
            last_level_clock: self.last_level_clock,
            clock_revision_told: self.clock_revision_told,
            weather: self.weather,
        };
        let entering = self.level_sync.remove(dimension).unwrap_or_default();
        self.level_sync
            .insert(std::mem::take(&mut self.config.dimension), leaving);
        (
            self.last_clock,
            self.last_rate,
            self.last_level_clock,
            self.clock_revision_told,
            self.weather,
        ) = (
            entering.last_clock,
            entering.last_rate,
            entering.last_level_clock,
            entering.clock_revision_told,
            entering.weather,
        );
        self.config.dimension = dimension.to_owned();
        self.refresh_dimension_shape();
    }

    fn refresh_dimension_shape(&mut self) {
        let dimension = &self.config.dimension;
        self.dimension_type = self
            .sync
            .id(
                "minecraft:dimension_type",
                self.config.levels.dimension_type(dimension),
            )
            .unwrap_or(0);
        self.encoder
            .set_dimension(self.config.levels.get(dimension));
    }

    /// ServerPlayer.teleport(TeleportTransition) into the level the hub now names
    /// (`set_dimension`): ClientboundRespawnPacket keeping all data, then vanilla's packet order.
    /// Nothing tracked in the old level is removed one by one: the client drops its whole level.
    ///
    /// Through a `portal`, vanilla finds the exit (an End platform, a Nether
    /// portal, a spawn column) before the teleport; here it is found once
    /// the destination has loaded around `at`. Until [`Self::land`] the
    /// client gets no position, so it stays on its level loading screen
    /// instead of showing the player in the air at `at`.
    pub fn change_level(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        pitch: Option<f32>,
        portal: bool,
        portal_cooldown: i32,
        ctx: &TickCtx,
    ) {
        self.change_level_with(i, at, yaw, pitch, portal, portal_cooldown, ctx, true);
    }

    /// [`Self::change_level`], with the command tree left out when `send_tree` is false: the
    /// game then asks the permission nodes with the player in the new level and sends the tree
    /// itself (`send_commands`).
    pub fn change_level_with(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        pitch: Option<f32>,
        portal: bool,
        portal_cooldown: i32,
        ctx: &TickCtx,
        send_tree: bool,
    ) {
        if self.guests[i].credits_pending {
            let rotation = [yaw, pitch.unwrap_or(self.guests[i].pitch)];
            self.respawn_with(i, at, Some(rotation), ctx, send_tree);
            return;
        }
        let info = self.spawn_info(i, portal_cooldown, ctx.sea_level);
        self.close_container_for(i);
        self.before_travel(i);
        if self.guests[i].replay.is_some() {
            self.replay_dropped(i);
        }
        let left = self.guests[i].dimension;
        self.guests.update(i, |g| {
            // Out of the old level with its chunks (ChunkMap.removeEntity).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            g.dimension = self.config.dimension.as_str().into();
            g.level_entered = self.ticks;
            g.credits_pending = false;
            g.clear_player_displacements();
            // A mod's collision exclusions were the old level's (arismoko/horizon#3717).
            g.collision_exclusions.clear();
            // A mod's weather and time for the player were the old level's.
            g.weather_override = None;
            g.time_override = None;
            // So were the blocks told under its ground claims, and their repair.
            g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
            // The load timer is not restarted: vanilla resets the client's loaded state on death and
            // respawn only, and covers a level change with its separate `isChangingDimension` term.
            g.center = None;
            // A mod's view centre named a chunk of the level left.
            g.view_center = None;
            // The client's new player uses nothing (ClientPacketListener.handleRespawn, and the
            // server's stopUsingItem after the change): a Riptide charge, its launch and the use
            // the hub heard were the old one's.
            (g.riptide_charge, g.riptide_launch, g.heard_use) = (None, None, None);
            // Nor does it spin: the replay starts anew at the teleport that places it, without
            // the old player's launch or the old ticks still unplayed (the recorder's keyframe in
            // the new level has none). Its backlog credit goes on.
            super::prediction::LagCredit::park(g, self.ticks);
            g.yaw = yaw;
            if let Some(pitch) = pitch {
                g.pitch = pitch;
            }
            g.place(at);
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                // ClientboundRespawnPacket.KEEP_ALL_DATA.
                keep: 3,
            }));
        });
        // Its chunks, queues and entities left behind, or kept as a viewed level (arismoko/horizon#3716).
        self.leave_level(i, &left);
        self.guests[i].send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        if portal {
            self.guests.update(i, Self::begin_landing);
        } else {
            self.guests.update(i, |g| {
                g.landing = false;
                g.tp_held = false;
            });
            self.resend_teleport(i, None);
        }
        let g = &self.guests[i];
        g.send(&g.abilities_packet());
        self.send_level_info(i, ctx, !portal);
        // PlayerList.sendAllPlayerInfo: the inventory and the held slot.
        self.send_inventory(i);
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.send_active_effects(i);
        self.guests.update(i, |g| {
            // ServerPlayer.sendPostEffects.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
            // lastSentExp, lastSentHealth and lastSentFood; the client's new
            // player starts with the default air and no absorption.
            g.sent_health = None;
            g.reset_sent_exhaustion();
            g.sent_xp = None;
            g.sent_score = 0;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            g.sent_no_gravity = false;
            // Respawn KEEP_ALL_DATA copies the old player's tracked values,
            // including shared flags. Preserve the publication baseline so a
            // flag cleared after the level change is still sent to that client.
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
        });
    }

    /// The rest of a portal's [`Self::change_level`] once its exit is found:
    /// the position, LEVEL_CHUNKS_LOAD_START (the client's loading screen
    /// closes once its chunk is in) and TeleportTransition.PLAY_PORTAL_SOUND.
    pub fn land(&mut self, i: usize, at: [f64; 3]) {
        {
            let value = false;
            self.guests.update(i, |guest| guest.landing = value);
        }
        self.guests.update(i, |g| g.place(at)); // hold the exit chunk
        self.teleport(i, Some(at));
        let g = &self.guests[i];
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        }));
        g.send(&C::LevelEvent(play::LevelEvent {
            kind: 1032,
            pos: [0, 0, 0],
            data: 0,
            global: false,
        }));
    }
}

/// A packet Horizon sends as raw bytes (no fields worth a type).
/// multiplayer.disconnect.invalid_player_movement.
/// Mth.wrapDegrees.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// The packets of one player handled in a tick; the rest wait for the next.
const PACKETS_PER_TICK: usize = 400;
/// Legacy ordinary-packet transport counter, still used by conn::Undrained.
/// Hub retention uses provider byte credit instead; raw input never uses this cap.
pub(crate) const INBOX_LIMIT: usize = 20 * PACKETS_PER_TICK;
/// Legacy ordinary-packet transport wire counter, not a Hub inbox quota.
pub(crate) const INBOX_BYTES: usize = 16 << 20;

/// The `minecraft:gravity` attribute's default, for a guest whose body does not exist yet.
const PLAYER_GRAVITY: f64 = 0.08;

/// `ServerGamePacketListenerImpl.noBlocksAround` over a box: every block from `lo` to `hi` is
/// `isAir()` (`air`'s state table), in loaded chunks (a chunk not loaded yet is not known to be air).
pub fn no_blocks_in(world: &World, lo: [f64; 3], hi: [f64; 3], air: &ChunkEncoder) -> bool {
    let cell = |v: f64| v.floor() as i32;
    (cell(lo[0])..=cell(hi[0])).all(|x| {
        (cell(lo[2])..=cell(hi[2])).all(|z| {
            world.loaded(x, z)
                && (cell(lo[1])..=cell(hi[1])).all(|y| air.is_air(world.block(x, y, z).0))
        })
    })
}

/// `ServerGamePacketListenerImpl.getMaximumFlyingTicks`: 80 ticks, more where
/// gravity is weaker, none at all (never kicked) without gravity.
fn maximum_flying_ticks(gravity: f64) -> i32 {
    if gravity < f64::from(1.0E-5_f32) {
        return i32::MAX;
    }
    let modifier = 0.08 / gravity;
    // Mth.ceil is (int) with a floor correction; a double past int range
    // saturates like the Java cast.
    (80.0 * modifier.max(1.0)).ceil() as i32
}

fn invalid_movement() -> Tag {
    translatable("multiplayer.disconnect.invalid_player_movement", &[])
}

fn raw(id: i32, payload: Vec<u8>) -> C {
    C::Unknown(id, payload)
}

/// The joined states `Hub::note_joined` kept, if it kept them in the last
/// server tick: a level nobody tracked since (its guests gone, or none in it)
/// would otherwise pair its entities from states long past.
fn noted_last_tick(noted: Option<(u64, Vec<EntityState>)>, ticks: u64) -> Vec<EntityState> {
    match noted {
        Some((tick, joined)) if tick + 1 == ticks => joined,
        _ => Vec::new(),
    }
}

/// ClientboundTickingStatePacket: the tick rate and whether the game is frozen.
fn ticking_state(rate: f32, frozen: bool) -> C {
    let mut w = horizon_protocol::buf::Writer::new();
    w.f32(rate);
    w.bool(frozen);
    raw(ids::TICKING_STATE, w.data)
}

/// What the others see of a guest's body, from its server-side state.
pub fn guest_body(g: &Guest) -> BodyFlags {
    let m = g.motion.as_deref();
    BodyFlags {
        gliding: g.fall_flying || g.glide_end_unsent,
        swimming: m.is_some_and(|m| m.swimming),
        crawling: m.is_some_and(|m| m.pose == crate::pose::Pose::Swimming && !m.swimming),
        crouching: m.is_some_and(|m| m.pose == crate::pose::Pose::Crouching),
        spin_attack: m.is_some_and(|m| m.auto_spin_attack_ticks > 0),
        held_pose: m.filter(|m| m.held_pose).map(|m| m.pose),
        on_fire: m.is_some_and(|m| m.fire_ticks > 0),
        // ServerPlayer.updateInvisibilityStatus: a spectator is always invisible.
        invisible: g.effects.get("invisibility").is_some() || g.spectator(),
        glowing: g.effects.get("glowing").is_some(),
    }
}

/// Entity.DATA_SHARED_FLAGS_ID of a player: on fire 0x01, crouching 0x02,
/// sprinting 0x08, swimming 0x10, invisible 0x20, glowing 0x40, gliding 0x80.
fn shared_flags(sneaking: bool, sprinting: bool, body: &BodyFlags) -> i8 {
    let mut shared = 0i8;
    if body.on_fire {
        shared |= 0x01;
    }
    if sneaking {
        shared |= 0x02;
    }
    if sprinting {
        shared |= 0x08;
    }
    if body.swimming {
        shared |= 0x10;
    }
    if body.invisible {
        shared |= 0x20;
    }
    if body.glowing {
        shared |= 0x40;
    }
    if body.gliding {
        shared |= -128;
    }
    shared
}

/// What the entries of one `PlayerInfoUpdate` may add up to: the frame limit less room for the packet
/// id, the actions byte and the entry count.
const INFO_BATCH_LIMIT: usize = horizon_protocol::frame::MAX_FRAME - 1024;

/// `entries` split, in order, into packets whose frames stay under the frame limit: a batch ends before
/// the entry that would pass `INFO_BATCH_LIMIT` (an entry is measured as it is encoded, which is
/// above the frame's compressed size). One entry alone is under the limit (a profile holds at most 16
/// properties of at most 32767 characters), so a batch is never empty, except for no entries at all:
/// that gives one empty batch, as the join always sent its list.
fn info_batches(actions: u8, entries: Vec<play::PlayerInfo>) -> Vec<Vec<play::PlayerInfo>> {
    use horizon_protocol::buf::{Codec, Writer};
    let mut batches = vec![Vec::new()];
    let mut size = 0;
    for entry in entries {
        let mut one = play::PlayerInfoUpdate {
            actions,
            entries: vec![entry],
        };
        let mut w = Writer::new();
        play::PlayerInfoUpdate::write(&one, &mut w);
        let entry_size = w.data.len();
        let entry = one.entries.pop().expect("the entry just put in");
        let batch = batches.last_mut().expect("a batch is always open");
        if !batch.is_empty() && size + entry_size > INFO_BATCH_LIMIT {
            batches.push(vec![entry]);
            size = entry_size;
        } else {
            batch.push(entry);
            size += entry_size;
        }
    }
    batches
}

/// `ExtraCodecs.PROPERTY_MAP`'s limit: a client rejects a player list update with more properties.
pub const MAX_LISTED_PROPERTIES: usize = 16;

/// The profile properties the player list gives a player: those it logged
/// in with, or for the integrated server's owner (who logs in with none) the
/// signed-in account's, once fetched (`IntegratedServer.getSingleplayerProfile`),
/// with the properties a mod set (`overrides`) over them by name. An override neither takes the
/// account's other properties away nor, set before the fetch finished, keeps the fetched skin
/// from showing. At most 16 are listed (a client refuses more): the overrides win, and the
/// properties that are not overridden fill the slots left, in their order.
fn listed_properties(
    logged_in: &[horizon_protocol::packets::login::Property],
    overrides: &[horizon_protocol::packets::login::Property],
    owner: bool,
    profile: Option<&super::OwnerProfile>,
) -> Vec<horizon_protocol::packets::login::Property> {
    type Property = horizon_protocol::packets::login::Property;
    let base: &[Property] = match profile {
        Some(profile) if owner => profile.properties(),
        _ => logged_in,
    };
    // The overrides, one a name (the later wins), at most 16.
    let mut wins: Vec<&Property> = Vec::new();
    for property in overrides {
        match wins.iter_mut().find(|p| p.name == property.name) {
            Some(old) => *old = property,
            None => wins.push(property),
        }
    }
    wins.truncate(MAX_LISTED_PROPERTIES);
    let mut room = MAX_LISTED_PROPERTIES - wins.len();
    let mut listed: Vec<Property> = Vec::with_capacity(MAX_LISTED_PROPERTIES);
    for property in base {
        match wins.iter().find(|p| p.name == property.name) {
            Some(win) => {
                if !listed.iter().any(|p| p.name == win.name) {
                    listed.push((*win).clone());
                }
            }
            None if room > 0 => {
                room -= 1;
                listed.push(property.clone());
            }
            None => {}
        }
    }
    for win in wins {
        if !listed.iter().any(|p| p.name == win.name) {
            listed.push(win.clone());
        }
    }
    listed
}

/// The source in wire slot order: hands, armor feet..head, body, saddle.
fn equipment_source(g: &Guest, index: usize) -> Option<&ItemStack> {
    match index {
        0 => g.inventory.get(g.selected)?.as_ref(),
        1 => g.offhand.as_ref(),
        2..=5 => g.armor[5 - index].as_ref(),
        6 => g.equipment[horizon_items::equipment::BODY].as_ref(),
        7 => g.equipment[horizon_items::equipment::SADDLE].as_ref(),
        _ => None,
    }
}

/// The original neighbour check of `next_batch`'s readiness: each of the nine
/// columns around `c` (itself included) is a full chunk in `chunks` or a proto
/// chunk `proto` reports.
fn neighbours_scanned(
    chunks: &crate::chunk_map::ChunkMap,
    proto: impl Fn(i32, i32) -> bool,
    c: &Chunk,
) -> bool {
    (-1..=1).all(|dz| {
        (-1..=1).all(|dx| {
            let (x, z) = (c.x + dx, c.z + dz);
            chunks.contains_key(&(x, z)) || proto(x, z)
        })
    })
}

/// `neighbours_scanned`, with the resident-neighbourhood index as a fast path:
/// a column whose nine columns are all resident (`ChunkMap::surrounded`) is ready
/// without the nine lookups. Anything else takes the scan, so the answer is the
/// scan's in every case.
fn neighbours_ready(
    chunks: &crate::chunk_map::ChunkMap,
    proto: impl Fn(i32, i32) -> bool,
    c: &Chunk,
) -> bool {
    chunks.surrounded((c.x, c.z)) || neighbours_scanned(chunks, proto, c)
}

/// The stonecutter table a player's menu on this server numbers its buttons
/// by: a remote player's client lists the packet's choices
/// (`SyncData::stonecutting`), while an integrated server's owner plays in
/// the window that runs it, which lists this game's own recipes (None).
pub(crate) fn stonecutter_table(
    owner: Option<u128>,
    player: u128,
    sync: &SyncData,
) -> Option<&std::sync::Arc<[crate::stations::Stonecutting]>> {
    (owner != Some(player)).then_some(&sync.stonecutting)
}

#[cfg(test)]
pub(super) mod tests;

/// `AgeableMob.DATA_BABY_ID` in an entity state's meta (absent: grown up).
fn entity_is_baby(e: &EntityState) -> bool {
    e.meta
        .iter()
        .any(|(index, _, v)| *index == 16 && matches!(v, Value::Bool(true)))
}

/// `LivingEntity.isAlive` in an entity state's meta: `DATA_HEALTH_ID` (9) is
/// absent at its default of 1, and a living entity at no health is not alive.
fn living_entity_alive(e: &EntityState) -> bool {
    !e.meta
        .iter()
        .any(|(index, _, v)| *index == 9 && matches!(v, Value::Float(h) if *h <= 0.0))
}

/// `HappyGhast.canBeCollidedWith` / `Shulker.canBeCollidedWith` /
/// `AbstractBoat.canBeCollidedWith` — the only three overrides in vanilla 26.3
/// (`Entity.canBeCollidedWith` is false) — as support for feet at `at`: the
/// player's box overlaps the entity's box and its feet rest on the box's top.
///
/// A happy ghast's server-side answer for a player is its still timeout, which
/// `HappyGhast.tick` renews whenever `scanPlayerAboveGhast` sees a
/// non-spectator player in the box above its top; feet resting on the top and
/// overlapping is inside that box, so this player is the one holding it still
/// in vanilla. (Horizons mob tick renews the flag from its one selected
/// player; the hub does not borrow that narrower answer.)
fn vanilla_solid_entity_supports_feet(e: &EntityState, at: [f64; 3], player_width: f32) -> bool {
    let (half, top_lo, top_hi) = match e.kind.as_str() {
        "minecraft:happy_ghast" => {
            if entity_is_baby(e) || !living_entity_alive(e) {
                return false;
            }
            (2.0, 4.0, 4.0)
        }
        "minecraft:shulker" => {
            if !living_entity_alive(e) {
                return false;
            }
            // The lid's lift as it peeks: the state carries only the peek
            // target, not the eased amount, so the top keeps the range of
            // `solid_entity_supports_feet`.
            (0.5, 1.0, 1.5)
        }
        kind if kind.ends_with("boat") || kind.ends_with("raft") => (0.6875, 0.5625, 0.5625),
        _ => return false,
    };
    let reach = f64::from(player_width) / 2.0 + half;
    (at[0] - e.position[0]).abs() <= reach
        && (at[2] - e.position[2]).abs() <= reach
        && at[1] >= e.position[1] + top_lo - 0.0625
        && at[1] <= e.position[1] + top_hi + 0.0625
}

fn solid_entity_supports_feet(e: &EntityState, at: [f64; 3], player_width: f32) -> bool {
    let (half, top_lo, top_hi) = match e.kind.as_str() {
        "minecraft:happy_ghast" => {
            // `HappyGhast.canBeCollidedWith`: a baby happy ghast (a ghastling)
            // or a dead one is never collidable, so lenient floating's wider
            // reach must not spare a player standing where an adult's top
            // would be.
            if entity_is_baby(e) || !living_entity_alive(e) {
                return false;
            }
            (2.0, 4.0, 4.0)
        }
        "minecraft:shulker" => {
            // `Shulker.canBeCollidedWith` is `isAlive()`: a dead shulker is
            // never collidable, even under lenient floating's wider reach.
            if !living_entity_alive(e) {
                return false;
            }
            // A peeking shulker extends up to +0.5 blocks.
            (0.5, 1.0, 1.5)
        }
        kind if kind.ends_with("boat") || kind.ends_with("raft") => (0.6875, 0.5625, 0.5625),
        _ => return false,
    };
    let reach = f64::from(player_width) / 2.0 + half + 0.0625;
    (at[0] - e.position[0]).abs() <= reach
        && (at[2] - e.position[2]).abs() <= reach
        && at[1] >= e.position[1] + top_lo - 0.15
        && at[1] <= e.position[1] + top_hi + 0.55
}

#[cfg(test)]
mod solid_entity_floating_tests {
    use super::{EntityState, solid_entity_supports_feet, vanilla_solid_entity_supports_feet};
    use horizon_protocol::entity_data::Value;

    fn state(kind: &str, position: [f64; 3], meta: Vec<(u8, i32, Value)>) -> EntityState {
        EntityState {
            kind: kind.into(),
            position,
            meta,
            ..Default::default()
        }
    }

    #[test]
    fn vanilla_solid_entity_supports_feet_matches_can_be_collided_with() {
        let ghast = state("minecraft:happy_ghast", [10.0, 100.0, 20.0], vec![]);
        // Feet on the four-block top, overlapping the box (half 2.0 + player half 0.3).
        assert!(vanilla_solid_entity_supports_feet(
            &ghast,
            [10.0, 104.0, 20.0],
            0.6
        ));
        assert!(vanilla_solid_entity_supports_feet(
            &ghast,
            [12.2, 104.0, 22.2],
            0.6
        ));
        // Hovering above the top, sunk below it, or clear of the box is no support.
        assert!(!vanilla_solid_entity_supports_feet(
            &ghast,
            [10.0, 104.2, 20.0],
            0.6
        ));
        assert!(!vanilla_solid_entity_supports_feet(
            &ghast,
            [10.0, 103.8, 20.0],
            0.6
        ));
        assert!(!vanilla_solid_entity_supports_feet(
            &ghast,
            [12.4, 104.0, 20.0],
            0.6
        ));
        // A baby happy ghast is never collidable, and a dead one neither
        // (`HappyGhast.canBeCollidedWith`: `!isBaby() && isAlive()`).
        let baby = state(
            "minecraft:happy_ghast",
            [10.0, 100.0, 20.0],
            vec![(16, 0, Value::Bool(true))],
        );
        assert!(!vanilla_solid_entity_supports_feet(
            &baby,
            [10.0, 104.0, 20.0],
            0.6
        ));
        let dead_ghast = state(
            "minecraft:happy_ghast",
            [10.0, 100.0, 20.0],
            vec![(9, 0, Value::Float(0.0))],
        );
        assert!(!vanilla_solid_entity_supports_feet(
            &dead_ghast,
            [10.0, 104.0, 20.0],
            0.6
        ));

        let shulker = state("minecraft:shulker", [0.0, 80.0, 0.0], vec![]);
        assert!(vanilla_solid_entity_supports_feet(
            &shulker,
            [0.0, 81.0, 0.0],
            0.6
        ));
        assert!(vanilla_solid_entity_supports_feet(
            &shulker,
            [0.0, 81.5, 0.0],
            0.6
        ));
        let dead_shulker = state(
            "minecraft:shulker",
            [0.0, 80.0, 0.0],
            vec![(9, 0, Value::Float(0.0))],
        );
        assert!(!vanilla_solid_entity_supports_feet(
            &dead_shulker,
            [0.0, 81.0, 0.0],
            0.6
        ));

        // A boat is collidable as it stands (`AbstractBoat.canBeCollidedWith`).
        let boat = state("minecraft:oak_boat", [5.0, 70.0, 5.0], vec![]);
        assert!(vanilla_solid_entity_supports_feet(
            &boat,
            [5.0, 70.5625, 5.0],
            0.6
        ));
        assert!(!vanilla_solid_entity_supports_feet(
            &boat,
            [5.0, 70.7625, 5.0],
            0.6
        ));

        // No other entity overrides `canBeCollidedWith`.
        let zombie = state("minecraft:zombie", [0.0, 70.0, 0.0], vec![]);
        assert!(!vanilla_solid_entity_supports_feet(
            &zombie,
            [0.0, 71.95, 0.0],
            0.6
        ));
    }

    #[test]
    fn solid_entity_supports_feet_covers_happy_ghast_shulker_boat_and_raft() {
        let ghast = state("minecraft:happy_ghast", [10.0, 100.0, 20.0], vec![]);
        assert!(solid_entity_supports_feet(&ghast, [10.0, 104.0, 20.0], 0.6));
        assert!(solid_entity_supports_feet(&ghast, [12.2, 104.0, 22.2], 0.6));
        assert!(!solid_entity_supports_feet(
            &ghast,
            [10.0, 106.0, 20.0],
            0.6
        ));
        assert!(!solid_entity_supports_feet(
            &ghast,
            [15.0, 104.0, 20.0],
            0.6
        ));
        // A baby happy ghast is never collidable (`HappyGhast.canBeCollidedWith`:
        // `!isBaby()`), even at the adult's top under lenient floating's reach.
        let baby = state(
            "minecraft:happy_ghast",
            [10.0, 100.0, 20.0],
            vec![(16, 0, Value::Bool(true))],
        );
        assert!(!solid_entity_supports_feet(&baby, [10.0, 104.0, 20.0], 0.6));
        // A dead happy ghast is never collidable either
        // (`HappyGhast.canBeCollidedWith`: `!isBaby() && isAlive()`), even at
        // the adult's top under lenient floating's reach.
        let dead_ghast = state(
            "minecraft:happy_ghast",
            [10.0, 100.0, 20.0],
            vec![(9, 0, Value::Float(0.0))],
        );
        assert!(!solid_entity_supports_feet(
            &dead_ghast,
            [10.0, 104.0, 20.0],
            0.6
        ));

        let shulker = state("minecraft:shulker", [0.0, 80.0, 0.0], vec![]);
        assert!(solid_entity_supports_feet(&shulker, [0.0, 81.0, 0.0], 0.6));
        assert!(solid_entity_supports_feet(&shulker, [0.0, 81.5, 0.0], 0.6));
        // A dead shulker is never collidable (`Shulker.canBeCollidedWith`
        // is `isAlive()`), even at its top under lenient floating's reach.
        let dead_shulker = state(
            "minecraft:shulker",
            [0.0, 80.0, 0.0],
            vec![(9, 0, Value::Float(0.0))],
        );
        assert!(!solid_entity_supports_feet(
            &dead_shulker,
            [0.0, 81.0, 0.0],
            0.6
        ));
        assert!(!solid_entity_supports_feet(&shulker, [0.0, 83.0, 0.0], 0.6));

        let boat = state("minecraft:oak_boat", [5.0, 70.0, 5.0], vec![]);
        assert!(solid_entity_supports_feet(&boat, [5.0, 70.5625, 5.0], 0.6));
        assert!(!solid_entity_supports_feet(&boat, [5.0, 73.0, 5.0], 0.6));

        let raft = state("minecraft:bamboo_chest_raft", [5.0, 70.0, 5.0], vec![]);
        assert!(solid_entity_supports_feet(&raft, [5.0, 70.5625, 5.0], 0.6));
        let zombie = state("minecraft:zombie", [0.0, 70.0, 0.0], vec![]);
        assert!(!solid_entity_supports_feet(&zombie, [0.0, 71.95, 0.0], 0.6));
    }
}

/// Whether a rejected `moved too quickly!` packet is an impossible non-gliding vertical jump
/// (such as a mace vclip) or an extreme teleport spoof (>20 blocks/packet) for `Check::Blatant`.
fn blatant_moved_too_quickly(
    d: [f64; 3],
    excess_sq: f64,
    packets: i32,
    fall_flying: bool,
) -> Option<String> {
    if fall_flying {
        return None;
    }
    let pkts = packets.max(1);
    if d[1] >= 8.0 {
        Some(format!(
            "vertical jump exceeded limit (dx {:+.2} dy {:+.2} dz {:+.2}, {pkts} pkt)",
            d[0], d[1], d[2]
        ))
    } else if excess_sq > 400.0 * f64::from(pkts) {
        Some(format!(
            "teleport distance exceeded limit (dx {:+.2} dy {:+.2} dz {:+.2}, {pkts} pkt)",
            d[0], d[1], d[2]
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod blatant_moved_too_quickly_tests {
    use super::blatant_moved_too_quickly;

    #[test]
    fn flags_mace_vclip_and_extreme_teleport_but_ignores_ordinary_fast_bursts() {
        // Exact mace vclip packet observed live (0.0, 22.0, 0.0) and fly step (0.0, 11.88, 0.0)
        let vclip = blatant_moved_too_quickly([0.0, 22.0, 0.0], 484.0, 1, false);
        assert!(
            vclip
                .as_deref()
                .is_some_and(|s| s.contains("vertical jump"))
        );
        let fly_step = blatant_moved_too_quickly([0.0, 11.88, 0.0], 141.1, 1, false);
        assert!(
            fly_step
                .as_deref()
                .is_some_and(|s| s.contains("vertical jump"))
        );
        // Extreme coordinate spoof (12178, -64, 10720)
        let tp = blatant_moved_too_quickly([12178.5, -64.0, 10720.7], 2.6e8, 1, false);
        assert!(
            tp.as_deref()
                .is_some_and(|s| s.contains("teleport distance"))
        );
        // Ordinary ~10-15 block horizontal/downward lag bursts stay vanilla-only
        assert!(blatant_moved_too_quickly([9.86, -1.81, -0.30], 100.6, 1, false).is_none());
        assert!(blatant_moved_too_quickly([2.0, -1.4, -14.8], 225.0, 1, false).is_none());
        // Fall-flying (elytra) is exempt
        assert!(blatant_moved_too_quickly([0.0, 22.0, 0.0], 484.0, 1, true).is_none());
    }

    /// Any move the vanilla check refused, with any numbers: a gliding player's is never blatant;
    /// a rise of 8 blocks or more always is, whatever else the move did; under that, only more
    /// than 20 blocks a packet over what was expected; and no number breaks it (not a number,
    /// infinity, a count of no packets or fewer).
    #[test]
    fn any_refused_move_is_judged_by_its_rise_then_its_distance() {
        use crate::lan::fuzz_rng::{Rng, seeds, steps};
        let odd = [
            0.0,
            7.999_999,
            8.0,
            25.0,
            400.0,
            400.000_001,
            1.0e12,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        for seed in seeds(8) {
            let mut rng = Rng::new(seed);
            let (mut rises, mut far) = (0, 0);
            for step in 0..steps(5000) {
                let number = |rng: &mut Rng, span: f64| {
                    if rng.chance(0.15) {
                        rng.pick(&odd)
                    } else {
                        rng.range(-span, span)
                    }
                };
                let d = [
                    number(&mut rng, 40.0),
                    number(&mut rng, 30.0),
                    number(&mut rng, 40.0),
                ];
                let excess = number(&mut rng, 3000.0);
                let packets = rng.below(9) as i32 - 2;
                let at = format!("seed {seed}, step {step}: {d:?}, {excess}, {packets}");
                assert!(
                    blatant_moved_too_quickly(d, excess, packets, true).is_none(),
                    "{at}"
                );
                let said = blatant_moved_too_quickly(d, excess, packets, false);
                if d[1] >= 8.0 {
                    rises += 1;
                    assert!(said.is_some_and(|s| s.starts_with("vertical jump")), "{at}");
                } else if excess > 400.0 * f64::from(packets.max(1)) {
                    far += 1;
                    assert!(
                        said.is_some_and(|s| s.starts_with("teleport distance")),
                        "{at}"
                    );
                } else {
                    assert_eq!(said, None, "{at}");
                }
            }
            assert!(
                rises > 0 && far > 0,
                "seed {seed}: {rises} rises, {far} far moves"
            );
            // A step up of 8 to 25 blocks, as the cheats take it: in any burst of packets.
            for _ in 0..200 {
                let d = [
                    rng.range(-3.0, 3.0),
                    rng.range(8.0, 25.0),
                    rng.range(-3.0, 3.0),
                ];
                let packets = 1 + rng.below(5) as i32;
                let said = blatant_moved_too_quickly(d, rng.range(0.0, 700.0), packets, false);
                assert!(
                    said.is_some_and(|s| s.starts_with("vertical jump")),
                    "{d:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod guest_lookup_and_tab_list_tests {
    use super::*;
    use crate::lan::guest::GuestKind;
    use crate::lan::{NetConfig, Out, data};
    use horizon_protocol::ids::play::clientbound as id;
    use std::sync::mpsc::{Receiver, channel};

    fn test_hub() -> Hub {
        let mut sync = data::SyncData::empty();
        sync.builtin.registries.insert(
            "minecraft:entity_type".to_string(),
            horizon_protocol::registry::Ids::from_names(vec!["minecraft:player".to_string()]),
        );
        let sync = Arc::new(sync);
        let net = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "LookupTest".into(), 4)
        };
        let lan = Lan::start_with(sync.clone(), net).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 4,
            simulation_distance: 4,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 600,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        Hub::new(
            lan,
            sync,
            encoder,
            config,
            crate::test_resources::loop_context(
                horizon_world::native_load_context::LoopSide::Server,
            ),
        )
    }

    #[test]
    fn dropped_stack_follows_component_edits_and_replacement_in_the_same_slot() {
        use crate::lan::entity::States;
        use horizon_protocol::entity_data::{Value, serializer};
        use horizon_protocol::item::{Component, component};

        let mut hub = test_hub();
        let mut states = States::default();
        let mut check = |source: &ItemStack, count, map| {
            states.reuse_drop_stacks(1);
            states.clear();
            let (e, stack) = states.add_drop(5, 7, Some(source), &mut hub);
            let stack = stack.unwrap();
            assert_eq!(stack.count, count);
            assert_eq!(
                stack.component(component::MAP_ID),
                Some(&Component::Int(map))
            );
            e.meta
                .push((8, serializer::ITEM_STACK, Value::Item(Some(stack))));
        };
        let mut first = ItemStack::new("minecraft:filled_map", 2);
        first.data_mut().map_id = Some(42);
        check(&first, 2, 42);
        check(&first, 2, 42);
        first.data_mut().map_id = Some(43);
        check(&first, 2, 43);
        first.count = 1;
        check(&first, 1, 43);
        let mut replacement = ItemStack::new("minecraft:filled_map", 1);
        replacement.data_mut().map_id = Some(44);
        check(&replacement, 1, 44);
    }

    fn hub_with_named_clocks(names: &[&str]) -> Hub {
        let mut sync = data::SyncData::empty();
        sync.dynamic.registries.insert(
            "minecraft:world_clock".to_string(),
            names.iter().map(|&name| (name.to_string(), None)).collect(),
        );
        let sync = Arc::new(sync);
        let net = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "PartialTest".into(), 4)
        };
        let lan = Lan::start_with(sync.clone(), net).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 4,
            simulation_distance: 4,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 600,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        Hub::new(
            lan,
            sync,
            encoder,
            config,
            crate::test_resources::loop_context(
                horizon_world::native_load_context::LoopSide::Server,
            ),
        )
    }

    /// A hub whose sync knows three world clocks: overworld (0), the end (1)
    /// and a test clock (2).
    fn hub_with_clock_ids() -> Hub {
        hub_with_named_clocks(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "minecraft:test_clock",
        ])
    }

    /// `ServerClockInstance.packNetworkState`: the full sync packet carries each
    /// clock instance's partial tick (and rate), not a 0 partial.
    #[test]
    fn time_packet_carries_each_clocks_partial_tick() {
        let mut hub = hub_with_clock_ids();
        hub.overworld_partial = 0.37;
        hub.end_partial = 0.61;
        hub.level_clock = Some(("minecraft:test_clock".to_string(), 2.0, 0.53));
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let C::SetTime(packet) = hub.time_packet(&world, 1.0) else {
            panic!("a SetTime packet");
        };
        let by_id: std::collections::HashMap<i32, (f32, f32)> = packet
            .clocks
            .iter()
            .map(|c| (c.clock, (c.partial_tick, c.rate)))
            .collect();
        assert_eq!(by_id[&0], (0.37, 1.0), "the overworld clock");
        assert_eq!(by_id[&1], (0.61, 1.0), "the end clock");
        assert_eq!(by_id[&2], (0.53, 2.0), "the level clock");
    }

    /// `time_packet` / `time_packet_for` builds the LAN join full-sync `SetTime`
    /// packet (sent in `send_level_info` and on clock mutations). Every registered
    /// world clock must carry its own `(total_ticks, partial_tick, rate)` rather than
    /// falling back to End values when neither Overworld nor the active level clock.
    #[test]
    fn lan_join_full_sync_time_packet_carries_every_clocks_total_partial_and_fractional_rate() {
        let mut hub = hub_with_named_clocks(&[
            "minecraft:overworld",
            "minecraft:the_end",
            "minecraft:test_clock",
            "custom:lunar",
        ]);
        hub.overworld_day = Some(1000);
        hub.overworld_partial = 0.37;
        hub.end_partial = 0.61;
        hub.level_clock = Some(("minecraft:test_clock".to_string(), 1.25, 0.25));
        hub.clocks
            .insert("minecraft:overworld".to_string(), (1000, 0.37, 1.0));
        hub.clocks
            .insert("minecraft:the_end".to_string(), (500, 0.61, 0.75));
        hub.clocks
            .insert("minecraft:test_clock".to_string(), (2400, 0.25, 1.25));
        hub.clocks
            .insert("custom:lunar".to_string(), (777, 0.53, 2.5));

        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        world.day_time = 2400;
        world.end_clock = 500;
        world.game_time = 9000;

        let triples = |packet: C| -> std::collections::HashMap<i32, (i64, f32, f32)> {
            let C::SetTime(set_time) = packet else {
                panic!("a SetTime packet");
            };
            assert_eq!(set_time.game_time, 9000);
            set_time
                .clocks
                .into_iter()
                .map(|c| (c.clock, (c.total_ticks, c.partial_tick, c.rate)))
                .collect()
        };

        let by_id = triples(hub.time_packet(&world, 1.0));
        assert_eq!(by_id[&0], (1000, 0.37, 1.0), "overworld clock");
        assert_eq!(
            by_id[&1],
            (500, 0.61, 0.75),
            "end clock with fractional rate"
        );
        assert_eq!(by_id[&2], (2400, 0.25, 1.25), "active level clock");
        assert_eq!(
            by_id[&3],
            (777, 0.53, 2.5),
            "non-active custom clock keeps its own total, partial, and fractional rate"
        );

        // Per-player `time_override` still adjusts only the visible level clock.
        let relative = triples(hub.time_packet_for(&world, 1.0, Some((100, true))));
        assert_eq!(
            relative[&2],
            (2500, 0.25, 1.25),
            "relative override on visible clock"
        );
        assert_eq!(relative[&3], (777, 0.53, 2.5), "custom clock untouched");

        let fixed = triples(hub.time_packet_for(&world, 1.0, Some((6000, false))));
        assert_eq!(
            fixed[&2],
            (6000, 0.25, 0.0),
            "fixed override freezes visible clock"
        );
        assert_eq!(fixed[&1], (500, 0.61, 0.75), "end clock untouched");
        assert_eq!(fixed[&3], (777, 0.53, 2.5), "custom clock untouched");
    }

    /// `modifyClock`: a partial reset whose total moved within the tick's
    /// step (a paused clock set +1) is still published at once, not
    /// swallowed by the jump threshold in `sync_world`.
    #[test]
    fn a_clock_mutation_publishes_even_inside_the_jump_step() {
        let mut hub = hub_with_clock_ids();
        let (mut guest, rx) = make_guest(1, 42, "Paused");
        guest.placed = true;
        hub.guests.push(guest);
        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        world.day_time = 100;
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let mut ctx = TickCtx {
            sea_level: 63,
            world: &mut world,
            entities: &[],
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 0.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
        };
        hub.overworld_partial = 0.5;
        hub.sync_world(&ctx);
        drain_packet_ids(&rx);
        hub.ticks = 1;
        // Paused: total +1 is inside the step (1) and the rate is unchanged,
        // so without a mutation nothing is told.
        ctx.world.day_time = 101;
        hub.sync_world(&ctx);
        assert!(drain_packet_ids(&rx).is_empty(), "inside the step, silence");
        // The mutation (the partial reset to 0) is told whole at once; the
        // revision this level has now published is recorded with its clocks.
        hub.overworld_partial = 0.0;
        hub.clock_revision = hub.clock_revision.wrapping_add(1);
        hub.tick(&mut ctx);
        assert_eq!(
            drain_packet_ids(&rx)
                .into_iter()
                .filter(|packet| *packet == id::SET_TIME)
                .count(),
            1,
            "the mutation is told once"
        );
        hub.sync_world(&ctx);
        assert!(drain_packet_ids(&rx).is_empty(), "not told twice");
    }

    /// `modifyClock` across levels: a mutation is retained until each level's
    /// pass has published it. The first level's publication and the dimension
    /// switch must not swallow it for the next level (or tell it twice there).
    #[test]
    fn a_clock_mutation_is_retained_for_the_next_dimension_pass() {
        let mut hub = hub_with_clock_ids();
        let (mut usual, usual_rx) = make_guest(1, 42, "Usual");
        usual.placed = true;
        let (mut far, far_rx) = make_guest(2, 43, "Far");
        far.placed = true;
        far.dimension = "minecraft:the_nether".into();
        hub.guests.push(usual);
        hub.guests.push(far);
        let mut world = World::new(horizon_world::registry::BlockStateId(0), 0);
        world.day_time = 100;
        let mut next_entity = 2;
        let border = crate::worldborder::WorldBorder::default();
        let ctx = TickCtx {
            sea_level: 63,
            world: &mut world,
            entities: &[],
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 0.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: None,
            border: &border,
            streaming: None,
        };
        let set_times = |rx: &Receiver<Out>| {
            drain_packet_ids(rx)
                .into_iter()
                .filter(|packet| *packet == id::SET_TIME)
                .count()
        };
        hub.ticks = 1;
        hub.last_clock = 100;
        hub.last_rate = 0.0;
        hub.sync_world(&ctx);
        assert_eq!(set_times(&usual_rx), 0, "settled");
        assert_eq!(set_times(&far_rx), 0, "settled");
        // Paused +1 inside the step, with the partial reset: the mutation.
        ctx.world.day_time = 101;
        hub.clock_revision = hub.clock_revision.wrapping_add(1);
        hub.sync_world(&ctx);
        assert_eq!(set_times(&usual_rx), 1, "the level in place is told");
        assert_eq!(set_times(&far_rx), 0, "the other level is not watching");
        hub.set_dimension("minecraft:the_nether");
        hub.sync_world(&ctx);
        assert_eq!(
            set_times(&far_rx),
            1,
            "the next dimension's pass is told as well"
        );
        assert_eq!(set_times(&usual_rx), 0);
        hub.sync_world(&ctx);
        assert_eq!(set_times(&far_rx), 0, "and only once there");
        hub.set_dimension("minecraft:overworld");
        hub.sync_world(&ctx);
        assert_eq!(set_times(&usual_rx), 0, "back in the first, already told");
    }

    fn make_guest(conn: u32, uuid: u128, name: &str) -> (Guest, Receiver<Out>) {
        let (tx, rx) = channel();
        let g = Guest::new(
            super::super::Joined {
                conn,
                uuid,
                name: name.into(),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(4),
                brand: "vanilla".into(),
                sender: super::super::PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(std::sync::atomic::AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32 + 100,
            [0.5, 64.0, 0.5],
            4,
        );
        (g, rx)
    }

    fn drain_packet_ids(rx: &Receiver<Out>) -> Vec<i32> {
        let mut ids = Vec::new();
        let mut one = |body: &[u8]| {
            let mut r = horizon_protocol::buf::Reader::new(body);
            if let Ok(pid) = r.varint() {
                ids.push(pid);
            }
        };
        while let Ok(out) = rx.try_recv() {
            match out {
                Out::Packet(bytes) => one(&bytes),
                Out::Packets(batch) => batch.iter().for_each(|b| one(b)),
                Out::Disconnect(_) => {}
            }
        }
        ids
    }

    #[test]
    fn duplicate_uuid_lookups_match_linear_scan() {
        let mut hub = test_hub();

        // Duplicate UUID 42: row 0 unplaced, row 1 placed.
        let (mut g0, _rx0) = make_guest(1, 42, "DupPlayer");
        g0.placed = false;
        let (mut g1, _rx1) = make_guest(2, 42, "DupPlayer");
        g1.placed = true;
        // Single UUID 77 unplaced, single UUID 78 placed.
        let (mut g2, _rx2) = make_guest(3, 77, "UnplacedSolo");
        g2.placed = false;
        let (mut g3, _rx3) = make_guest(4, 78, "PlacedSolo");
        g3.placed = true;

        hub.guests.extend([g0, g1, g2, g3]);

        // entity_hidden_from / set_entity_hidden_from / with_viewer_tracker
        assert_eq!(hub.entity_hidden_from(42, 999), Some(false));
        assert_eq!(hub.set_entity_hidden_from(42, 999, true), Some(true));
        assert_eq!(hub.entity_hidden_from(42, 999), Some(true));
        assert!(!hub.guests[0].tracker.entity_hidden(999));
        assert!(hub.guests[1].tracker.entity_hidden(999));
        assert_eq!(
            hub.with_viewer_tracker(42, |t| t.entity_hidden(999)),
            Some(true)
        );
        assert_eq!(hub.entity_hidden_from(77, 999), None);
        assert_eq!(hub.entity_hidden_from(78, 999), Some(false));

        // holder_guest: duplicate UUID 55 with fake in nether (row 4), unplaced network (row 5), placed network (row 6).
        let (mut f0, _) = make_guest(0, 55, "FakeHolder");
        f0.kind = GuestKind::Fake;
        f0.placed = true;
        f0.dimension = "minecraft:the_nether".into();
        let (mut n0, _) = make_guest(10, 55, "OfflineHolder");
        n0.placed = false;
        let (mut n1, _) = make_guest(11, 55, "OnlineHolder");
        n1.placed = true;
        n1.dimension = "minecraft:overworld".into();

        // Single-row fake (uuid 56) and single-row online (uuid 57).
        let (mut f1, _) = make_guest(0, 56, "SoloFake");
        f1.kind = GuestKind::Fake;
        f1.placed = true;
        f1.dimension = "minecraft:the_end".into();
        let (mut n2, _) = make_guest(12, 57, "SoloOnline");
        n2.placed = true;
        n2.dimension = "minecraft:the_end".into();

        hub.guests.extend([f0, n0, n1, f1, n2]);

        // Online placed row takes priority over fake in matching dimension.
        assert_eq!(
            hub.holder_guest(55, "minecraft:the_nether").map(|g| g.conn),
            Some(11)
        );
        // Remove the placed online row (index 6): now falls back to placed fake in matching dimension.
        let _ = hub.guests.remove(6);
        assert_eq!(
            hub.holder_guest(55, "minecraft:the_nether").map(|g| g.conn),
            Some(0)
        );
        assert!(hub.holder_guest(55, "minecraft:overworld").is_none());
        assert_eq!(
            hub.holder_guest_any_level(55, "minecraft:overworld")
                .map(|g| g.conn),
            Some(0)
        );
        // Single-row fast paths:
        assert_eq!(
            hub.holder_guest(56, "minecraft:the_end").map(|g| g.uuid),
            Some(56)
        );
        assert!(hub.holder_guest(56, "minecraft:overworld").is_none());
        assert_eq!(
            hub.holder_guest_any_level(56, "minecraft:overworld")
                .map(|g| g.uuid),
            Some(56)
        );
        assert_eq!(
            hub.holder_guest(57, "minecraft:overworld").map(|g| g.conn),
            Some(12)
        );

        // resolve_profile index parity (UUID and ASCII case-insensitive name).
        assert_eq!(
            hub.guests.uuid_index(42).map(|i| hub.guests[i].conn),
            Some(1)
        );
        assert_eq!(
            hub.guests
                .name_indexes("placedsolo")
                .next()
                .map(|i| hub.guests[i].conn),
            Some(4)
        );
    }

    #[test]
    fn duplicate_conn_lookups_for_tick_end_and_flush_progress() {
        let mut hub = test_hub();

        let (mut f0, _) = make_guest(0, 1001, "Fake0");
        f0.kind = GuestKind::Fake;
        f0.known_movement = [1.0, 2.0, 3.0];
        f0.movement_this_tick = false;
        f0.sent_health = Some((20.0, 20, false));
        f0.post_effects_dirty = true;

        let (mut f1, _) = make_guest(0, 1002, "Fake1");
        f1.kind = GuestKind::Fake;
        f1.known_movement = [4.0, 5.0, 6.0];
        f1.movement_this_tick = false;
        f1.sent_health = Some((20.0, 20, false));
        f1.post_effects_dirty = true;

        let (mut p0, _) = make_guest(5, 1005, "Player5");
        p0.known_movement = [7.0, 8.0, 9.0];
        p0.movement_this_tick = false;
        p0.sent_health = Some((20.0, 20, false));
        p0.post_effects_dirty = true;

        hub.guests.extend([f0, f1, p0]);

        hub.client_tick_end(0, None);
        assert_eq!(hub.guests[0].known_movement, [0.0; 3]);
        assert_eq!(hub.guests[1].known_movement, [4.0, 5.0, 6.0]);

        hub.client_tick_end(5, None);
        assert_eq!(hub.guests[2].known_movement, [0.0; 3]);

        hub.flush_progress(0);
        assert!(!hub.guests[0].post_effects_dirty);
        assert!(hub.guests[1].post_effects_dirty);

        hub.flush_progress(5);
        assert!(!hub.guests[2].post_effects_dirty);
    }

    #[test]
    fn a_hide_and_a_show_send_one_packet_to_each_viewer_they_change() {
        let mut hub = test_hub();

        let (mut alice, rx_alice) = make_guest(1, 101, "Alice");
        alice.placed = true;
        alice.permission = 0;

        let (mut bob, rx_bob) = make_guest(2, 102, "Bob");
        bob.placed = true;
        bob.permission = 0;

        let (mut carol, rx_carol) = make_guest(3, 103, "Carol");
        carol.placed = true;
        carol.permission = 2;

        let (mut dave, rx_dave) = make_guest(4, 104, "Dave");
        dave.placed = true;
        dave.permission = 1;

        hub.guests.extend([alice, bob, carol, dave]);

        hub.publish_roster();
        hub.sync_tab_lists();
        for rx in [&rx_alice, &rx_bob, &rx_carol, &rx_dave] {
            drain_packet_ids(rx);
        }

        // Hide Bob from players with permission < 2.
        hub.set_hidden(102, Some(2));
        hub.sync_tab_lists();

        assert_eq!(drain_packet_ids(&rx_alice), vec![id::PLAYER_INFO_REMOVE]);
        assert!(drain_packet_ids(&rx_bob).is_empty());
        assert!(drain_packet_ids(&rx_carol).is_empty());
        assert_eq!(drain_packet_ids(&rx_dave), vec![id::PLAYER_INFO_REMOVE]);

        hub.set_hidden(102, None);
        hub.sync_tab_lists();

        assert_eq!(drain_packet_ids(&rx_alice), vec![id::PLAYER_INFO_UPDATE]);
        assert!(drain_packet_ids(&rx_bob).is_empty());
        assert!(drain_packet_ids(&rx_carol).is_empty());
        assert_eq!(drain_packet_ids(&rx_dave), vec![id::PLAYER_INFO_UPDATE]);

        // A second sync is a no-op.
        hub.sync_tab_lists();
        assert!(drain_packet_ids(&rx_alice).is_empty());
        assert!(drain_packet_ids(&rx_dave).is_empty());
    }

    #[test]
    fn bench_guest_lookups_scaling() {
        let mut hub = test_hub();
        let n = 512_u32;
        let mut rxs = Vec::with_capacity(n as usize);
        for c in 1..=n {
            let (mut g, rx) = make_guest(c, u128::from(c) + 10_000, &format!("P{c}"));
            g.placed = true;
            g.sent_health = Some((20.0, 20, false));
            hub.guests.push(g);
            rxs.push(rx);
        }

        // 1. client_tick_end + flush_progress (512 players x 20 ticks): indexed vs linear scan
        let ticks = 20;
        let t0 = std::time::Instant::now();
        let mut acc_lin = 0usize;
        for _ in 0..ticks {
            for c in 1..=n {
                if let Some(i) = hub.guests.iter().position(|g| g.conn == c) {
                    acc_lin = acc_lin.wrapping_add(i);
                }
                if let Some(i) = hub.guests.iter().position(|g| g.conn == c) {
                    acc_lin = acc_lin.wrapping_add(i);
                }
            }
        }
        let dt_conn_lin = t0.elapsed();

        let t1 = std::time::Instant::now();
        let mut acc_idx = 0usize;
        for _ in 0..ticks {
            for c in 1..=n {
                if let Some(i) = hub.guests.connection_index(c) {
                    acc_idx = acc_idx.wrapping_add(i);
                }
                if let Some(i) = hub.guests.connection_index(c) {
                    acc_idx = acc_idx.wrapping_add(i);
                }
            }
        }
        let dt_conn_idx = t1.elapsed();
        assert_eq!(acc_lin, acc_idx);

        // 2. holder_guest (512 players x 20 passes): indexed vs linear scan
        let t2 = std::time::Instant::now();
        let mut h_lin = 0u32;
        for _ in 0..ticks {
            for c in 1..=n {
                let uuid = u128::from(c) + 10_000;
                let g = hub
                    .guests
                    .iter()
                    .find(|g| g.placed && g.uuid == uuid && g.participates_online())
                    .or_else(|| {
                        hub.guests.iter().find(|g| {
                            g.placed
                                && g.uuid == uuid
                                && !g.participates_online()
                                && g.dimension == "minecraft:overworld"
                        })
                    });
                if let Some(g) = g {
                    h_lin = h_lin.wrapping_add(g.conn);
                }
            }
        }
        let dt_holder_lin = t2.elapsed();

        let t3 = std::time::Instant::now();
        let mut h_idx = 0u32;
        for _ in 0..ticks {
            for c in 1..=n {
                let uuid = u128::from(c) + 10_000;
                if let Some(g) = hub.holder_guest(uuid, "minecraft:overworld") {
                    h_idx = h_idx.wrapping_add(g.conn);
                }
            }
        }
        let dt_holder_idx = t3.elapsed();
        assert_eq!(h_lin, h_idx);

        eprintln!(
            "BENCH hub 512 guests | conn (20 ticks x2): lin={:.3}ms idx={:.3}ms ({:.1}x) | holder_guest (20x): lin={:.3}ms idx={:.3}ms ({:.1}x)",
            dt_conn_lin.as_secs_f64() * 1e3,
            dt_conn_idx.as_secs_f64() * 1e3,
            dt_conn_lin.as_secs_f64() / dt_conn_idx.as_secs_f64().max(1e-9),
            dt_holder_lin.as_secs_f64() * 1e3,
            dt_holder_idx.as_secs_f64() * 1e3,
            dt_holder_lin.as_secs_f64() / dt_holder_idx.as_secs_f64().max(1e-9),
        );
    }

    #[test]
    fn for_each_far_player_id_visits_the_players_of_other_hubs() {
        let mut hub = test_hub();
        let (mut local, _rx_local) = make_guest(1, 10_001, "Local");
        local.placed = true;
        hub.guests.push(local);

        let (tx_far, _rx_far) = channel();
        let far_sender =
            crate::lan::PlayerSender::new(tx_far, Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        for (conn, uuid, entity_id, name) in [
            (1u32, 10_001u128, 100u32, "Local"),
            (2u32, 20_002u128, 200u32, "RemoteA"),
            (3u32, 30_003u128, 300u32, "RemoteB"),
        ] {
            hub.lan.shared.roster_set(crate::lan::RosterEntry {
                conn,
                uuid,
                name: name.into(),
                entity_id,
                sender: far_sender.clone(),
                info: play::PlayerInfo {
                    uuid,
                    name: Some(name.into()),
                    properties: Vec::new(),
                    chat_session: None,
                    game_mode: Some(0),
                    listed: Some(true),
                    latency: Some(10),
                    display_name: None,
                    list_order: Some(0),
                    show_hat: Some(true),
                },
                latency: Arc::new(std::sync::atomic::AtomicI32::new(10)),
                permission: 0,
                debug_subscriptions: Vec::new(),
                chat_visibility: 0,
                scoreboard: None,
                place: None,
            });
        }

        let mut ids = Vec::new();
        hub.for_each_far_player_id(|entity_id, uuid| ids.push((entity_id, uuid)));
        assert_eq!(ids, vec![(200, 20_002), (300, 30_003)]);
    }
}
