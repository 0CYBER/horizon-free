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
use std::sync::{Arc, Mutex, atomic::Ordering};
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
    /// A legacy guard installed explicitly by a host. Native mods may declare its types.
    pub chat_filter: Option<SharedChatGuard>,
    /// Dedicated servers and their regions share an immutable matcher for `text_allowed`.
    word_list: Option<horizon_server_files::chat_guard::WordList>,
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
    /// region to kick them off the connection they had (`Game::kick_away_duplicates`).
    pub away_duplicates: Vec<(u128, u32)>,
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
/// A player's display name was formatted. Replace `displayname` to change it. Both sides.
#[inline(never)]
pub fn native_player_name_format(context: &LoopContext, username: &Text, displayname: &mut Text) {
    crate::native_client_hooks::player_name_format(context, username, displayname);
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
impl Hub {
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
            word_list: None,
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
    /// Notes in the shared roster that this hub holds its players now: a region the watchdog lets go loses those,
    /// and no others ([`Hub::drop_away_players`]).
    pub fn hold_guests(&self) {
        let mine = |conn| self.guest(conn).is_some();
        (self.lan.shared).roster_hold(mine, self.abandoned.as_ref());
    }
    /// The player on `conn` is on the way to another game: none holds them until it takes them in.
    pub fn hold_on_the_way(&self, conn: u32) {
        self.lan.shared.roster_hold(|c| c == conn, None);
    }
    /// The player on `conn`, whose region was let go while it handed them over: no game takes them in any more.
    pub fn drop_on_the_way(&self, conn: u32, reason: &Tag) {
        let sender = {
            let roster = self.lan.shared.roster.lock().unwrap();
            (roster.iter().find(|e| e.conn == conn)).map(|e| e.sender.clone())
        };
        if let Some(sender) = sender {
            sender.disconnect(reason.clone());
        }
        self.lan.shared.roster_remove(conn);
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
            held_by: self.abandoned.clone(),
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
                // takeover). `try_admit` lets a login in only once no hub holds
                // the player, so this is the backstop: without it two rows would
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
                let away = (self.remote_roster().into_iter()).find(|e| e.uuid == uuid);
                if let Some(conn) = away.map(|e| e.conn) {
                    self.away_duplicates.push((uuid, conn));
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
        // Chat waiting for the services' keys came first; only the session goes on waiting.
        let inbox = self.guests.update(i, |g| {
            let mut inbox = std::collections::VecDeque::new();
            for entry in std::mem::take(&mut g.chat_waits) {
                match entry {
                    InboxItem::Kept(packet, credit)
                        if !matches!(packet, S::ChatSessionUpdate(_)) =>
                    {
                        inbox.push_back(InboxItem::Packet(packet, credit));
                    }
                    session => g.chat_waits.push_back(session),
                }
            }
            inbox.append(&mut g.inbox);
            inbox
        });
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
                        .update(i, |g| g.displacements.acknowledge(&p.data));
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
        self.lan.shared.logout_pending(uuid)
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
    pub fn hold_player_logout(&mut self, uuid: u128) -> Arc<super::Logout> {
        self.lan.shared.hold_logout(uuid, self.abandoned.clone())
    }
    /// The player on `conn` is about to read their file: it stays theirs until they are placed
    /// ([`Hub::release_login`]) or gone, also when their connection ends before.
    pub fn hold_login(&mut self, conn: u32) {
        let waiting = (self.guest(conn)).filter(|g| !g.placed && g.participates_online());
        if let Some(uuid) = waiting.map(|g| g.uuid) {
            let guard = self.hold_player_logout(uuid);
            self.update_guest(conn, |g| g.logout_guard = Some(guard));
        }
    }
    /// The guest at `i` is placed and in the roster, which says from here that their file is theirs.
    pub(super) fn release_login(&mut self, i: usize) {
        self.guests.update(i, |g| drop(g.logout_guard.take()));
    }
    /// The event owns the guard even if the game drops the event without handling it.
    pub fn leave_event(&mut self, mut guest: Guest) -> HostEvent {
        if guest.participates_online() && guest.logout_guard.is_none() {
            guest.logout_guard = Some(self.hold_player_logout(guest.uuid));
        }
        HostEvent::Left(Box::new(guest))
    }
    pub(super) fn remove_guest(&mut self, i: usize, reason: &str) -> Guest {
        let mut g = self.guests.remove(i);
        // Before the roster forgets them: a new login of theirs waits for the one or the other.
        if g.participates_online() {
            g.logout_guard = Some(self.hold_player_logout(g.uuid));
        }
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
            // An entry that outlives them would keep their next login waiting (`Shared::still_leaving`).
            self.lan.shared.roster_remove(g.conn);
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
    /// The players the region with the mark `region` still held when the watchdog let it go and its hub could not
    /// drop them itself (a hang: its thread has it). Each is disconnected with `reason`, and every other player
    /// sees them go; nothing of theirs is saved. Their connections.
    pub fn drop_away_players(
        &mut self,
        region: &Arc<std::sync::atomic::AtomicBool>,
        reason: &Tag,
    ) -> Vec<u32> {
        let theirs = |e: &&super::RosterEntry| {
            (e.held_by.as_ref()).is_some_and(|by| Arc::ptr_eq(by, region))
        };
        let gone: Vec<super::RosterEntry> = {
            let roster = self.lan.shared.roster.lock().unwrap();
            roster.iter().filter(theirs).cloned().collect()
        };
        for e in &gone {
            e.sender.disconnect(reason.clone());
            self.player_gone(e.conn, e.uuid, e.entity_id as i32, &e.name, false);
        }
        gone.iter().map(|e| e.conn).collect()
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
    /// Server mods' commands changed: every player gets their tree again.
    /// Kept directly in `hub.rs` so its `horizon-mod-api-gen` replacement key stays
    /// `horizon_client_lib::lan::hub::Hub::set_mod_commands`.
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
include!("hub/chunks.rs");
include!("hub/inbox.rs");
include!("hub/join.rs");
include!("hub/messaging.rs");
include!("hub/player_sync.rs");
include!("hub/regions.rs");
include!("hub/respawn.rs");
include!("hub/visibility.rs");
#[cfg(test)]
#[path = "hub/tests/blatant_moved_too_quickly_tests.rs"]
mod blatant_moved_too_quickly_tests;
#[cfg(test)]
#[path = "hub/tests/guest_lookup_and_tab_list_tests.rs"]
mod guest_lookup_and_tab_list_tests;
#[cfg(test)]
#[path = "hub/tests/solid_entity_floating_tests.rs"]
mod solid_entity_floating_tests;
#[cfg(test)]
pub(super) mod tests;
