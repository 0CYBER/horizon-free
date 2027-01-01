//! Entity tracking (ChunkMap.TrackedEntity / ServerEntity): the game describes
//! every entity it simulates as an `EntityState` each tick. A level's
//! `Entities` remember what its clients were last told about each entity,
//! once for all of them as vanilla's ServerEntity does, and produce the
//! movement, motion, metadata and equipment packets that bring them up to
//! date at the entity type's update interval (`tracking`); each client's
//! `Tracker` is the set of entities it has been paired with.
use super::tracking;
use horizon_protocol::viewed_levels::MAX_ENTITIES;
use horizon_protocol::{
    buf::pack_degrees,
    entity_data::{Particle, Value, serializer},
    head_rotation_sync::{self, Head},
    item::Stack,
    packets::{
        configuration::CustomPayload,
        play::{
            self, AddEntity, AttributeSnapshot, EntityPositionSync, MoveEntity, MoveEntityPos,
            MoveEntityPosRot, MoveEntityRot, PositionPath, RotateHead, SetEntityData,
            SetEntityLink, SetEntityMotion, SetEquipment, SetPassengers, UpdateAttributes,
            VecDelta,
        },
    },
};
use std::sync::Arc;

/// What the game says about one entity this tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityState {
    pub id: i32,
    pub uuid: u128,
    /// Registry id of the entity type (`minecraft:zombie`).
    pub kind: String,
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    pub on_ground: bool,
    pub velocity: [f64; 3],
    /// `AbstractHurtingProjectile.accelerationPower`, which goes to the
    /// clients bundled with the velocity it accelerates (none for an entity
    /// that is no hurting projectile).
    pub acceleration_power: Option<f64>,
    /// NewMinecartBehavior steps drained from the simulation since its last
    /// export. None selects the ordinary entity movement packets.
    pub minecart_steps: Option<Vec<play::MinecartStep>>,
    /// ClientboundAddEntityPacket.data (item frame direction, block state ...).
    pub data: i32,
    /// SynchedEntityData entries that differ from the defaults.
    pub meta: Vec<(u8, i32, Value)>,
    /// Entries marked dirty even if their values have not changed.
    pub forced_meta: [u64; 4],
    /// The defaults of entries `meta` leaves out while they are at them,
    /// sent when one goes back to its default (a calf grown up, a mob healed
    /// back to 1, wool grown back white) beyond Entity's own below.
    pub defaults: Vec<(u8, i32, Value)>,
    /// EquipmentSlot ordinals (0 main hand, 1 off hand, 2 feet, 3 legs,
    /// 4 chest, 5 head, 6 body, 7 saddle) and their stacks.
    pub equipment: Vec<(u8, Option<Stack>)>,
    /// A living entity's client-syncable attribute instances
    /// (`AttributeMap.getSyncableAttributes`), by registry id.
    pub attributes: Vec<AttributeSnapshot>,
    /// `Entity.getRequiresPrecisePosition` (primed TNT and falling blocks
    /// touching a block): moves are sent as full position syncs.
    pub precise: bool,
    /// `Entity.verticalCollision` and `Entity.horizontalCollision`: the last
    /// move's stops. An item that stopped on a block gets a full position
    /// sync rather than a 1/4096 delta whose decoded point is not the one it
    /// came to rest at (`ServerEntity.isFullPrecisionEncodingRequired`).
    pub vertical_collision: bool,
    pub horizontal_collision: bool,
    /// `Entity.needsSync`: send its changes this tick, due or not.
    pub needs_sync: bool,
    /// `Entity.syncPosition`: a living entity bounced this tick; where it is
    /// becomes a step of the next move sent (`SteppedInterpolationTracker`).
    pub sync_position: bool,
    /// `LivingEntity.createInterpolationHandler`: a `SteppedInterpolationTracker`
    /// on the server, so its moves are sent as stepped paths. Every other entity
    /// has a no-op tracker and sends a linear one.
    pub stepped: bool,
    /// Outside `DistanceManager.inEntityTickingRange`: `ChunkMap.tick` sends
    /// its changes only if it changed section or needs sync (its lead aside,
    /// which `Leashable` sends at once).
    pub idle: bool,
    /// Where it is, and none of its data: an idle entity no client can pair
    /// with this tick, whose data the tracker then never reads (game/network/lan_idle.rs).
    /// It is never paired.
    pub bare: bool,
    /// `Leashable.getLeashHolder`: the entity holding its lead.
    pub leash: Option<i32>,
    /// `ServerPlayer.isSpectator`: a player in spectator mode, whom only the
    /// clients of other spectators track (`ServerPlayer.broadcastToPlayer`).
    pub spectator: bool,
    /// `ServerPlayer.getCamera() != this`: a spectator watching through
    /// another entity is shown to nobody (`ServerPlayer.broadcastToPlayer`).
    pub watching: bool,
    /// A player a native mod hid (`native_hide_player`): only clients whose
    /// player has at least this permission level track it.
    pub hidden: Option<u8>,
    /// A tracking range in blocks a mod gave the entity, in place of its type's
    /// (`entity_set_tracking_range`). None: the type's.
    pub tracking_range: Option<f64>,
    /// A mod-declared general entity row (`GeneralRow`): paired with
    /// `horizon:general_entity` instead of vanilla `AddEntity`, and only with
    /// Horizon clients that negotiated both `horizon:general_entity` and
    /// `horizon:attachment_sync`.
    pub general: bool,
}

/// How long the room kept for entities has been far more than they need: a
/// crowd that has gone leaves its peak behind, which ordinary comings and
/// goings never do.
#[derive(Default)]
struct Slack(u32);

/// The states a level describes its entities with, kept from tick to tick:
/// each tick's are written over the last tick's in place, so the strings and
/// vectors in them are reused instead of being made and freed again for every
/// entity on every tick.
#[derive(Default)]
pub struct States {
    list: Vec<EntityState>,
    len: usize,
    /// For each slot, the entity id and the UUID last resolved for it by
    /// [`States::resolve_uuids`]: an entity keeps its UUID while its id stays
    /// the same, so the same slot's next state need not ask for it again.
    /// None until the slot resolves; every `i32` (including `i32::MIN`) is a
    /// valid entity id.
    resolved: Vec<Option<(i32, u128)>>,
    drops: drop_stacks::Sources,
    slack: Slack,
}

/// Who rides what this tick (`Entity.getPassengers`, `isPassenger`).
#[derive(Default)]
pub struct Riding {
    /// Each vehicle's passengers, in order.
    pub passengers: crate::fast_hash::FxHashMap<i32, Vec<i32>>,
    /// Each passenger's vehicle.
    pub vehicle: crate::fast_hash::FxHashMap<i32, i32>,
}

/// What the clients tracking an entity were last sent of its movement
/// (`ServerEntity.getPositionBase`, `getLastSentMovement` and its packed rotations).
#[derive(Clone, Copy)]
struct LastSent {
    position: [f64; 3],
    velocity: [f64; 3],
    /// Pitch and yaw.
    rotation: (i8, i8),
    head: i8,
}

/// What a level's clients were last told about one entity (ServerEntity's
/// fields), shared by every client that tracks it.
// The cold lists below are boxed on purpose: `Option<Box<Vec<_>>>` is one
// word where `Option<Vec<_>>` is three, and most entities never hold them.
#[allow(clippy::box_collection)]
struct ServerEntity {
    /// What the mods hear of it when a client starts or stops tracking it.
    tracked: Arc<Tracked>,
    /// The registry id of its type (None: a type the clients don't know,
    /// never paired).
    kind: Option<i32>,
    /// The type's tracking range in chunks, update interval (0: never),
    /// whether velocity is tracked, whether it is an `AbstractArrow` and its
    /// `AbstractHurtingProjectile.accelerationPower`.
    range: i32,
    /// A range in blocks a mod gave the entity (`EntityState::tracking_range`), whole blocks up.
    range_override: Option<i32>,
    interval: u32,
    track_deltas: bool,
    arrow: bool,
    power: Option<f64>,
    /// VecDeltaCodec's base: the last position sent.
    base: [f64; 3],
    /// lastSentYRot / lastSentXRot / lastSentYHeadRot.
    rotation: (i8, i8),
    head: i8,
    /// lastSentMovement.
    velocity: [f64; 3],
    /// NewMinecartBehavior.lerpSteps accumulated across tracking intervals.
    /// Boxed: only a minecart ever holds steps, so every other entity pays a
    /// pointer in its slot instead of a vec's three words.
    minecart_steps: Option<Box<Vec<play::MinecartStep>>>,
    /// SteppedInterpolationTracker: the positions where it bounced since the
    /// last move sent, with the ticks between them, and the ticks since the
    /// last one (-1 before the first update). Boxed for the same reason:
    /// most entities never bounce.
    tracked_steps: Option<Box<Vec<([f64; 3], i32)>>>,
    ticks_since_step: i32,
    /// trackedDataValues: the entity data the clients hold.
    meta: Vec<(u8, i32, Value)>,
    equipment: Vec<(u8, Option<Stack>)>,
    /// The attribute instances the clients hold.
    attributes: Vec<AttributeSnapshot>,
    was_on_ground: bool,
    tick: u32,
    teleport_delay: u32,
    /// lastPassengers, and wasRiding: a passenger's position isn't synced,
    /// and the first update after it dismounts is a full position sync.
    /// Boxed: only a vehicle ever holds passengers.
    passengers: Option<Box<Vec<i32>>>,
    was_riding: bool,
    /// The lead's holder the clients were told of.
    leash: Option<i32>,
    /// The level tick it was last seen in, its place in that tick's list, and
    /// whether it was added in it (its first update is the next tick's, but
    /// for one in `Entities::synced`).
    seen: u32,
    index: usize,
    added: bool,
    /// TrackedEntity.lastSectionPos: its pairs are checked again when it
    /// moves to another section.
    section: [i32; 3],
    /// Whether it was a spectator last tick: its pairs are checked again when
    /// that changes, as `ServerPlayer.broadcastToPlayer` answers otherwise.
    spectator: bool,
    /// Likewise for a spectator who watches through a camera.
    watching: bool,
    /// Likewise for a player a native mod hid.
    hidden: Option<u8>,
    /// A mod-declared general entity row (`EntityState::general`).
    general: bool,
}

/// An entity a client tracks, as the mods hear of it.
#[derive(Debug)]
pub struct Tracked {
    pub uuid: u128,
    /// Its type's registry id (`minecraft:zombie`).
    pub kind: Arc<str>,
}

/// A client started or stopped tracking an entity (`ServerEntity.addPairing`
/// and `removePairing`).
#[derive(Debug)]
pub struct TrackEvent {
    pub start: bool,
    pub entity: i32,
    pub tracked: Arc<Tracked>,
}

/// The entities one client tracks (`TrackedEntity.seenBy`, from the
/// client's side), and what started and stopped since the game last took
/// the events.
#[derive(Default)]
pub struct Tracker {
    pub(super) held_moves: crate::fast_hash::FxHashMap<i32, super::hub::mob_flow::Pending>,
    /// The newest motion and rotation packet held back per mob and packet id.
    pub(super) held_latest: crate::fast_hash::FxHashMap<(i32, i32), super::hub::mob_flow::Latest>,
    seen: crate::fast_hash::FxHashMap<i32, Arc<Tracked>>,
    /// A failed initial general-entity snapshot is retried on its next change,
    /// only for this tracking lifetime and connection.
    pub pending_general_snapshots: crate::fast_hash::FxHashSet<u32>,
    events: Vec<TrackEvent>,
    /// The cells this client tracks whole (`cells`).
    verified: crate::fast_hash::FxHashMap<(i32, i32), cells::Verified>,
    /// Entities (by UUID) a native mod hid from this client alone
    /// (`entity_set_visible_to`): never paired with it, whatever the other rules say.
    hidden: crate::fast_hash::FxHashSet<u128>,
    /// Entity data (by entity UUID) a native mod keeps for this client alone
    /// (`player_watch_entity_data`): put over what the game sends it for that entity.
    watches: crate::fast_hash::FxHashMap<u128, Vec<(u8, i32, Value)>>,
    /// The fake entities a native mod showed this client alone (`player_spawn_client_entity`).
    client_entities: crate::fast_hash::FxHashSet<i32>,
    /// How many ids `player_spawn_client_entity` has handed out, for the next one.
    client_entity_next: u32,
    /// The entities (by UUID) hidden from this client since its last sweep: the cells that hold one are
    /// dropped from `verified` at the start of the next sweep (`cells::drop_hidden`).
    hide_added: Vec<u128>,
    /// Players hidden by a permission node (`Hub::hidden` at `Hub::NODE_HIDDEN`, the game's
    /// `player_hide_node`) whom this client's player is granted to see: the game sets it.
    sees_hidden: Arc<crate::fast_hash::FxHashSet<u128>>,
}

/// One entity's packets, encoded once for all the clients they go to.
#[derive(Default)]
struct Bodies {
    all: Vec<super::Body>,
    /// What vanilla clients get instead when the packets contain Horizon-only data.
    vanilla: Option<Vec<super::Body>>,
}

/// Who a level's entities are tracked by this tick: a client's position,
/// view distance and chunks.
pub struct Viewer<'a> {
    pub entity_id: i32,
    /// Its player is in spectator mode: it tracks the other spectators too.
    pub spectator: bool,
    /// Its player's permission level: players a native mod hid from lower
    /// levels are not tracked by it.
    pub permission: u8,
    /// Its client is Horizon's (`Guest::is_horizon`): it may receive Horizon-only data.
    pub horizon: bool,
    /// Its connection negotiated head rotation sync (`Guest::negotiated_head_rotation_sync`):
    /// the exact head yaw goes with the byte-sized rotation packets.
    pub head_sync: bool,
    /// Its client negotiated both `horizon:general_entity` and
    /// `horizon:attachment_sync` (`Guest::negotiated_general_entity`): it may
    /// be paired with mod-declared general entities.
    pub general_entity: bool,
    /// It accepted a move since the last tick (ChunkMap.move): every pair
    /// of it is checked again.
    pub moved: bool,
    pub position: [f64; 3],
    pub view_distance: i32,
    pub chunks: &'a crate::fast_hash::FxHashSet<(i32, i32)>,
    /// A client that views this level from another (arismoko/horizon#3716): its areas here, centre and radius in
    /// chunks, which it tracks from in place of its position (`viewed_levels::entities`), and at
    /// most `MAX_ENTITIES` entities. None for a player in the level.
    pub sources: Option<&'a [((i32, i32), i32)]>,
    pub tracker: &'a mut Tracker,
    /// What the tick sends it, in order.
    pub out: &'a mut Vec<super::Body>,
    /// Where the entities it stops tracking were last sent, when asked (the prediction's replay).
    pub gone: Option<&'a mut Vec<[f64; 3]>>,
}

/// One entity as this tick's range checks read it: where it is
/// horizontally, its id, its tracking range in blocks (scaled by
/// `entity-broadcast-range-percentage`) and the chunk it is in (an index
/// into the tick's chunks).
#[derive(Clone, Copy)]
struct Probe {
    x: f64,
    z: f64,
    id: i32,
    uuid: u128,
    range: i32,
    /// The type's tracking range is 0 chunks and no mod range replaces it:
    /// `ChunkMap.addEntity` skips such an entity (`range != 0`), so it is
    /// never paired however near a client stands (a marker; its own
    /// `getAddEntityPacket` throws).
    never: bool,
    chunk: u32,
    spectator: bool,
    watching: bool,
    hidden: Option<u8>,
    general: bool,
}

/// One level's tracked entities (ChunkMap.entityMap).
#[derive(Default)]
pub struct Entities {
    /// `entity-broadcast-range-percentage` (None: 100), which scales every
    /// type's tracking range (MinecraftServer.getScaledTrackingDistance).
    pub range_percent: Option<i32>,
    /// The level's chunk alias (`Hub::level_alias`): a client tracks an entity in range at the
    /// entity's alias nearest it, so two players at two aliases of one place see each other and
    /// the mobs around them.
    pub alias: horizon_core::chunk_alias::LevelAlias,
    /// ServerLevel.tick runs the block ticks, the raids and
    /// ServerChunkCache.tick, then the entities, then
    /// ChunkMap.sendEntityChanges: an entity that joined the level before
    /// the entity pass by then (ids in these ranges, each from after its
    /// first number up to its second; a player aside) has its first update
    /// in the pass that pairs it, after that tick's own move. One the
    /// entities' own ticks added waits for the next pass, as vanilla's
    /// waits for the next tick.
    pub synced: Vec<(i32, i32)>,
    /// Entities not tracked yet, as they joined the level (`joined_states`):
    /// pairing (and a new ServerEntity's starting state) reads these, while
    /// this tick's own states drive the first update, as vanilla's
    /// ChunkMap.addEntity pairs at join time and sendEntityChanges then
    /// sends the tick's changes.
    pub joined: crate::fast_hash::FxHashMap<i32, EntityState>,
    /// Falling blocks and primed TNT paired last pass without an update,
    /// as they were after their first tick: this pass's first update for
    /// them reads these states instead of this tick's own.
    pub deferred_first: std::collections::HashMap<i32, EntityState>,
    states: slab::ServerEntities,
    slack: Slack,
    /// The states a region's tracker gave back, until the server's pass takes them in ([`Entities::unpark`]).
    parked: Vec<(i32, ServerEntity)>,
    /// The level tick, stamped on every entity still in the level.
    tick: u32,
    /// This tick's entities as the range checks read them, the chunks they
    /// are in (and each one's index), whether the client being checked has
    /// each chunk, and what each client makes of each entity ([`SEES`],
    /// [`TRACKS`]), kept between ticks.
    probes: Vec<Probe>,
    chunks: Vec<(i32, i32)>,
    chunk_index: crate::fast_hash::FxHashMap<(i32, i32), u32>,
    /// The entities in each of `chunks` (indices into `probes`): a client
    /// that moved checks only the chunks within its view distance.
    chunk_members: Vec<Vec<u32>>,
    flags: Vec<Vec<u8>>,
    /// Per-viewer entity indices newly paired this tick, kept between ticks.
    starts_scratch: Vec<Vec<usize>>,
    /// `send_two_phase`'s and its caller's working vectors, kept between ticks (cleared each use).
    active_scratch: Vec<usize>,
    wanted_scratch: Vec<u8>,
    needs_scratch: Vec<(bool, bool)>,
    made_scratch: Vec<runs::Made<'static>>,
    /// Whether a client starts tracking each entity this tick.
    pairs: Vec<bool>,
    /// The entities that appeared or moved to another section this tick
    /// (their pairs with every client are checked again), in order and as a
    /// flag per entity.
    moved: Vec<usize>,
    is_moved: Vec<bool>,
    /// The entities with nothing to send this tick (idle, not moved, no sync
    /// asked, leash as sent, paired before): unless a client starts tracking
    /// them, the send pass skips them without looking their state up again.
    /// Thousands of items frozen past the simulation distance cost a flag each.
    quiet: Vec<bool>,
    /// What each of `chunks` holds (`cells`).
    cells: cells::Cells,
    /// One entity's packets and their bodies, kept between entities.
    packets: Vec<play::Clientbound>,
    bodies: Bodies,
    /// Tests: force the send strategy.
    #[cfg(test)]
    send_apart_always: Option<bool>,
    /// Tests: one body for each packet, not ranges of shared chunks.
    #[cfg(test)]
    runs_off: bool,
}

/// The client sees the entity this tick, and already tracked it.
const SEES: u8 = 1;
const TRACKS: u8 = 2;

impl Entities {
    /// Sends the entities `uuids` to the clients that track them again, because what they are
    /// shown as changed (`entity_set_disguise`): each such client loses them, with their
    /// tracking stopping, and the next pass pairs them as they are now.
    ///
    /// Returns which viewer (its entity id) lost which entity (its UUID), for what the client keeps of the
    /// entity that the removal ends (a camera on it).
    pub fn repair(&mut self, uuids: &[u128], viewers: &mut [Viewer]) -> Vec<(i32, u128)> {
        let mut lost = Vec::new();
        for v in viewers {
            let found: Vec<(i32, u128)> = v
                .tracker
                .seen
                .iter()
                .filter(|(_, t)| uuids.contains(&t.uuid))
                .map(|(id, t)| (*id, t.uuid))
                .collect();
            if found.is_empty() {
                continue;
            }
            lost.extend(found.iter().map(|&(_, uuid)| (v.entity_id, uuid)));
            let ids: Vec<i32> = found.into_iter().map(|(id, _)| id).collect();
            for &id in &ids {
                v.tracker.forget(id);
            }
            v.out.push(
                play::Clientbound::RemoveEntities(play::RemoveEntities { ids })
                    .encode()
                    .into(),
            );
        }
        self.states.retain(|s| !uuids.contains(&s.tracked.uuid));
        lost
    }

    /// `ChunkMap.addEntity` after this tick's tracking pass: pair now without
    /// running sendChanges or advancing either clock. The first sendChanges
    /// belongs to the next pass, including for an arrow that lands meanwhile.
    pub fn pair_after_tick(
        &mut self,
        entities: &[EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        mut kind: impl FnMut(&str) -> Option<i32>,
    ) {
        for e in entities {
            if self.states.contains_key(&e.id) {
                continue;
            }
            let mut s = ServerEntity::new(e, kind(&e.kind), riding);
            s.seen = self.tick;
            // Pairing has already happened by the time the next pass runs.
            s.added = false;
            let mut range = s.range_blocks();
            let mut pending = riding.passengers(e.id).to_vec();
            while let Some(id) = pending.pop() {
                if let Some(passenger) = self.states.get(&id) {
                    range = range.max(passenger.range_blocks());
                } else if let Some(passenger) = entities.iter().find(|p| p.id == id) {
                    let p_range = if passenger.general {
                        tracking::general(&passenger.kind).map_or(5, |t| t.0)
                    } else {
                        tracking::settings(&passenger.kind).0
                    };
                    range = range.max(
                        override_blocks(passenger.tracking_range)
                            .map_or(i64::from(p_range) * 16, i64::from),
                    );
                }
                pending.extend_from_slice(riding.passengers(id));
            }
            let probe = Probe {
                x: e.position[0],
                z: e.position[2],
                id: e.id,
                uuid: e.uuid,
                range: tracking::scale_range_blocks(range, self.range_percent),
                never: s.range == 0 && s.range_override.is_none(),
                chunk: 0,
                spectator: e.spectator,
                watching: e.watching,
                hidden: e.hidden,
                general: s.general,
            };
            let chunks = [(
                (e.position[0].floor() as i32) >> 4,
                (e.position[2].floor() as i32) >> 4,
            )];
            let mut bodies: Option<Option<Bodies>> = None;
            for v in &mut *viewers {
                if v.entity_id == e.id
                    || v.tracker.is_tracking(e.id)
                    || (v.sources.is_some() && v.tracker.len() >= MAX_ENTITIES)
                    || !sees(v, &probe, &chunks, &mut [0], &self.alias, None)
                {
                    continue;
                }
                let Some(bodies) = bodies.get_or_insert_with(|| {
                    s.pairing_bodies(e, s.last_sent(), riding, &mut self.packets)
                }) else {
                    continue;
                };
                v.out.extend(bodies.to(v).iter().cloned());
                v.tracker.seen.insert(e.id, Arc::clone(&s.tracked));
                v.tracker.events.push(TrackEvent {
                    start: true,
                    entity: e.id,
                    tracked: Arc::clone(&s.tracked),
                });
            }
            self.states.insert(e.id, s);
        }
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }
    pub fn is_empty(&self) -> bool {
        self.states.len() == 0
    }

    /// One tracker for each of `regions`, holding the states of the entities last seen in its chunks
    /// (`region_of` a chunk's region); what no region owns stays.
    pub fn lend(
        &mut self,
        regions: usize,
        region_of: impl Fn((i32, i32)) -> Option<usize>,
    ) -> Vec<Entities> {
        let mut out: Vec<Entities> = (0..regions)
            .map(|_| Entities {
                range_percent: self.range_percent,
                tick: self.tick,
                ..Default::default()
            })
            .collect();
        let chunk = |s: &ServerEntity| (s.section[0], s.section[2]);
        for (id, s) in std::mem::take(&mut self.parked) {
            match region_of(chunk(&s)) {
                Some(r) => out[r].states.set(id, s),
                None => self.states.set(id, s),
            }
        }
        for (id, s) in self.states.extract_if(|s| region_of(chunk(s)).is_some()) {
            if let Some(r) = region_of(chunk(&s)) {
                out[r].states.set(id, s);
            }
        }
        out
    }

    /// A region's tracker back: its states parked, its pass count kept.
    pub fn park(&mut self, mut region: Entities) {
        self.tick = self.tick.max(region.tick);
        self.parked.extend(region.states.extract_if(|_| true));
    }

    /// The parked states among this tracker's own again: they are the newer.
    pub fn unpark(&mut self) {
        for (id, s) in std::mem::take(&mut self.parked) {
            self.states.set(id, s);
        }
    }

    /// How many passes the level's tracking has run.
    pub fn ticks(&self) -> u32 {
        self.tick
    }

    /// Whether the entity `id` is tracked (it was in the last tick's pass).
    pub fn tracks(&self, id: i32) -> bool {
        self.states.contains_key(&id)
    }

    pub(super) fn tracked_uuid(&self, id: i32) -> Option<u128> {
        self.states.get(&id).map(|state| state.tracked.uuid)
    }

    /// ChunkMap.addEntity tracks an entity as it joins the level, so its
    /// clients are paired with it as it was then. An entity the game added
    /// after the last tick's states were taken is first seen a tick later:
    /// it starts from the state it joined with (`joined`), not from where
    /// its first tick took it. Of the joined states, those of entities still
    /// in the level and not tracked yet are kept, with what this tick's own
    /// state carries for this tick alone (the minecart steps drained into it,
    /// `needs_sync`).
    pub fn joined_states(
        &self,
        entities: &[&EntityState],
        mut joined: Vec<EntityState>,
    ) -> crate::fast_hash::FxHashMap<i32, EntityState> {
        if joined.is_empty() {
            return Default::default();
        }
        let now: crate::fast_hash::FxHashMap<i32, &EntityState> = entities
            .iter()
            .filter(|e| !self.tracks(e.id))
            .map(|e| (e.id, *e))
            .collect();
        joined
            .drain(..)
            .filter_map(|mut j| {
                let e = now.get(&j.id)?;
                j.minecart_steps.clone_from(&e.minecart_steps);
                j.needs_sync = e.needs_sync;
                Some((j.id, j))
            })
            .collect()
    }

    /// The state an untracked entity is paired and started from: its joined
    /// state, or its own when it has none.
    fn pairing_state<'a>(&'a self, e: &'a EntityState) -> &'a EntityState {
        self.joined.get(&e.id).unwrap_or(e)
    }

    /// A falling block or primed TNT that has not moved yet at its pairing
    /// pass: it ticks after this pass (the late ordered pass), so its first
    /// update waits for the next pass, whose state is after that first tick,
    /// as vanilla's sendEntityChanges runs after the entity pass.
    fn deferred_first(s: &ServerEntity, e: &EntityState) -> bool {
        (e.kind == "minecraft:falling_block" || e.kind == "minecraft:tnt")
            && e.position == s.base
            && e.velocity.iter().all(|v| *v == 0.0)
    }

    /// One tick of ChunkMap.tick for the entities in the level now and the
    /// clients in it: each client first loses the entities that left its
    /// range or the level (one ClientboundRemoveEntitiesPacket), then each
    /// entity's changes are made once and go to every client tracking it,
    /// and the clients that start tracking it are paired with it. A client
    /// never tracks its own entity. `kind` names a type's registry id.
    pub fn tick(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        kind: impl FnMut(&str) -> Option<i32>,
    ) {
        // Where each client's output stood, for the ones with data a mod keeps (almost none).
        let marks: Vec<usize> = viewers
            .iter()
            .map(|v| {
                if v.tracker.watches.is_empty() {
                    usize::MAX
                } else {
                    v.out.len()
                }
            })
            .collect();
        self.track(entities, riding, viewers, kind);
        self.joined.clear();
        self.deferred_first.clear();
        for (v, mark) in viewers.iter_mut().zip(marks) {
            if mark != usize::MAX {
                apply_watches(v, mark);
            }
        }
    }

    fn track(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        mut kind: impl FnMut(&str) -> Option<i32>,
    ) {
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        self.probes.clear();
        self.chunks.clear();
        self.chunk_index.clear();
        for members in &mut self.chunk_members {
            members.clear();
        }
        self.moved.clear();
        self.is_moved.clear();
        self.is_moved.resize(entities.len(), false);
        self.quiet.clear();
        self.quiet.resize(entities.len(), false);
        // The states stamped this tick: when that is all of them, none left.
        let mut stamped = 0;
        self.states.begin();
        let mut previous_new = None;
        for (index, e) in entities.iter().enumerate() {
            let mut added = false;
            let s = match self.states.meet(e.id) {
                Some((slot, by_id)) => {
                    let s = self.states.at(slot);
                    // Found out of order: the next one is looked for after
                    // where this one was in the last tick's order.
                    if by_id && s.seen == now.wrapping_sub(1) {
                        let last = s.index;
                        self.states.resume_after(last);
                    }
                    self.states.at_mut(slot)
                }
                None => {
                    added = true;
                    let joined = self.pairing_state(e);
                    let previous = previous_new.map(|slot| self.states.at(slot));
                    let state = ServerEntity::new_after(joined, kind(&e.kind), riding, previous);
                    let slot = self.states.insert(e.id, state);
                    previous_new = Some(slot);
                    self.states.met_new(e.id, slot);
                    self.states.at_mut(slot)
                }
            };
            if s.seen != now {
                stamped += 1;
            }
            s.seen = now;
            s.index = index;
            // ChunkMap.addEntity, ChunkMap.tick's section change, and a
            // player going in or out of spectator mode (which ChunkMap.move
            // catches at the player's next move, a second later at most):
            // updatePlayers.
            let section = section_of(e.position);
            if added
                || section != s.section
                || e.spectator != s.spectator
                || e.watching != s.watching
                || e.hidden != s.hidden
                || override_blocks(e.tracking_range) != s.range_override
            {
                s.range_override = override_blocks(e.tracking_range);
                s.section = section;
                s.spectator = e.spectator;
                s.watching = e.watching;
                s.hidden = e.hidden;
                self.moved.push(index);
                self.is_moved[index] = true;
            }
            self.quiet[index] =
                !self.is_moved[index] && !s.added && e.idle && !e.needs_sync && e.leash == s.leash;
            let at = (
                (e.position[0].floor() as i32) >> 4,
                (e.position[2].floor() as i32) >> 4,
            );
            let next = self.chunks.len() as u32;
            let chunk = *self.chunk_index.entry(at).or_insert(next);
            if chunk == next {
                self.chunks.push(at);
                if self.chunk_members.len() == chunk as usize {
                    self.chunk_members.push(Vec::new());
                }
            }
            self.chunk_members[chunk as usize].push(index as u32);
            self.probes.push(Probe {
                x: e.position[0],
                z: e.position[2],
                id: e.id,
                uuid: e.uuid,
                range: tracking::scale_range_blocks(s.range_blocks(), self.range_percent),
                never: s.range == 0 && s.range_override.is_none(),
                chunk,
                spectator: e.spectator,
                watching: e.watching,
                hidden: e.hidden,
                general: s.general,
            });
        }
        self.states.end();
        // TrackedEntity.getEffectiveRange: a vehicle is tracked as far as its
        // widest indirect passenger, so a rider never leaves before its mount.
        for (&vehicle, passengers) in &riding.passengers {
            let Some(own) = self.states.get(&vehicle).filter(|s| s.seen == now) else {
                continue;
            };
            let (index, mut range) = (own.index, own.range_blocks());
            let mut pending = passengers.clone();
            while let Some(id) = pending.pop() {
                if let Some(s) = self.states.get(&id).filter(|s| s.seen == now) {
                    range = range.max(s.range_blocks());
                }
                pending.extend_from_slice(riding.passengers(id));
            }
            self.probes[index].range = tracking::scale_range_blocks(range, self.range_percent);
        }
        self.cells.update(
            now,
            &self.chunks,
            &self.chunk_members,
            &self.probes,
            &self.is_moved,
            &self.chunk_index,
        );
        self.pairs.clear();
        self.pairs.resize(entities.len(), false);
        // The per-player sweep runs shared out (#8158): every player's flags,
        // tracker and packets are its own, and the entities' state is only
        // read, so one player's sweep never depends on another's. What the
        // players start tracking meets the pairs after, in their order; each
        // player's packets keep their order, as vanilla's do.
        let mut flags = std::mem::take(&mut self.flags);
        flags.resize_with(viewers.len(), Vec::new);
        let mut starts = std::mem::take(&mut self.starts_scratch);
        starts.resize_with(viewers.len(), Vec::new);
        let mut players: Vec<(&mut Viewer, &mut Vec<u8>, &mut Vec<usize>)> = viewers
            .iter_mut()
            .zip(&mut flags)
            .zip(&mut starts)
            .map(|((viewer, flags), starts)| (viewer, flags, starts))
            .collect();
        {
            let (probes, chunks, members, states, is_moved, moved) = (
                &self.probes,
                &self.chunks,
                &self.chunk_members,
                &self.states,
                &self.is_moved,
                &self.moved,
            );
            // A cell met whole judges distance by its corner at one alias: off with an alias.
            let (cells_on, stats) = (self.cells.on() && !self.alias.is_some(), self.cells.stats());
            let alias = &self.alias;
            let chunk_index = &self.chunk_index;
            crate::parallel::par_chunks_mut(&mut players, 16, |players| {
                let mut held: Vec<u8> = Vec::new();
                let mut touched: Vec<usize> = Vec::new();
                let mut nearby = Vec::new();
                held.resize(chunks.len(), 0);
                for (v, flags, starts) in players {
                    flags.clear();
                    starts.clear();
                    // A cell that holds an entity hidden from it since its last
                    // sweep is no longer one this client tracks whole.
                    if !v.tracker.hide_added.is_empty() {
                        cells::drop_hidden(v, probes, chunks);
                    }
                    let (chunks, held) = (&**chunks, &mut *held);
                    let mut kept = 0;
                    let room = MAX_ENTITIES;
                    // A client that moved (ChunkMap.move), or whose own entity
                    // appeared or changed section (ChunkMap.tick's movedPlayers), has
                    // every pair checked again.
                    let all = v.moved
                        || states
                            .get(&v.entity_id)
                            .is_none_or(|s| s.seen != now || is_moved[s.index]);
                    if all {
                        // `sees` caps the range at its view distance, so only the
                        // entities in chunks that far from its own can be seen; the
                        // rest stay 0, as checking each of them gave.
                        flags.resize(probes.len(), 0);
                        let reach = v.view_distance + 1;
                        let (vx, vz) = (
                            (v.position[0].floor() as i32) >> 4,
                            (v.position[2].floor() as i32) >> 4,
                        );
                        let width = 2 * i64::from(reach) + 1;
                        // A hash lookup and sorting cost more than walking one
                        // slot in the contiguous chunk list.
                        let direct = !alias.is_some() && v.sources.is_none();
                        let indexed = direct
                            && reach >= 0
                            && width
                                .checked_mul(width)
                                .is_some_and(|area| (area as u64) < chunks.len() as u64 / 12);
                        nearby.clear();
                        if indexed {
                            for cx in vx - reach..=vx + reach {
                                for cz in vz - reach..=vz + reach {
                                    if let Some(&index) = chunk_index.get(&(cx, cz)) {
                                        nearby.push(index as usize);
                                    }
                                }
                            }
                            // Keep the same chunk order as the full sweep.
                            nearby.sort_unstable();
                        }
                        // Prune occupied cells once instead of looking up each distant chunk
                        // in a sparse viewer's cache. Aliases need the per-cell transform.
                        let prune =
                            indexed || (direct && v.tracker.verified.len() < chunks.len() / 2);
                        if prune {
                            v.tracker.verified.retain(|&(cx, cz), _| {
                                ((cx - vx).abs() <= reach && (cz - vz).abs() <= reach)
                                    || !chunk_index.contains_key(&(cx, cz))
                            });
                        }
                        let mut visit =
                            |&(cx, cz): &(i32, i32), members: &[u32], stat: &cells::Stat| {
                                let (cx, cz) = if direct {
                                    (cx, cz)
                                } else {
                                    // The chunk's alias nearest the client.
                                    let (ax, az) = alias.nearest_block(
                                        cx * 16 + 8,
                                        cz * 16 + 8,
                                        &[[v.position[0], v.position[2]]],
                                    );
                                    (ax >> 4, az >> 4)
                                };
                                if v.sources.is_none()
                                    && ((cx - vx).abs() > reach || (cz - vz).abs() > reach)
                                {
                                    if !prune {
                                        cells::drop_cell(v, (cx, cz));
                                    }
                                    return;
                                }
                                if cells_on
                                    && let Some(tracked) =
                                        cells::skip(v, (cx, cz), stat, members, probes, flags)
                                {
                                    kept += tracked;
                                    return;
                                }
                                let (kept_before, starts_before) = (kept, starts.len());
                                for &index in members {
                                    let index = index as usize;
                                    let p = &probes[index];
                                    if p.id == v.entity_id
                                        || !sees(v, p, chunks, held, alias, Some(&mut touched))
                                    {
                                        continue;
                                    }
                                    if v.tracker.seen.contains_key(&p.id) {
                                        flags[index] = SEES | TRACKS;
                                        kept += 1;
                                    } else if v.sources.is_none() || starts.len() + kept < room {
                                        // A viewing client collects no more starts than its world
                                        // could take with what it keeps so far; the cut below is exact.
                                        flags[index] = SEES;
                                        starts.push(index);
                                    }
                                }
                                if cells_on {
                                    let met = (kept - kept_before, starts.len() != starts_before);
                                    cells::record(v, (cx, cz), stat, members, probes, met);
                                }
                            };
                        if indexed {
                            for &index in &nearby {
                                visit(&chunks[index], &members[index], &stats[index]);
                            }
                        } else {
                            for ((chunk, members), stat) in chunks.iter().zip(members).zip(stats) {
                                visit(chunk, members, stat);
                            }
                        }
                    } else if v.tracker.seen.len() * 4 > probes.len() {
                        // Otherwise its pairs stay as they were, but for the
                        // entities that appeared or changed section; a client
                        // tracking much of the level goes through it in order.
                        flags.reserve(probes.len());
                        for (index, (p, &entity_moved)) in probes.iter().zip(is_moved).enumerate() {
                            let tracks = v.tracker.seen.contains_key(&p.id);
                            let flag = if p.id == v.entity_id
                                || (entity_moved
                                    && !sees(v, p, chunks, held, alias, Some(&mut touched)))
                            {
                                0
                            } else if tracks {
                                kept += 1;
                                SEES | TRACKS
                            } else if entity_moved {
                                starts.push(index);
                                SEES
                            } else {
                                0
                            };
                            flags.push(flag);
                        }
                    } else {
                        // One tracking little of it, from what it tracks.
                        flags.resize(probes.len(), 0);
                        for id in v.tracker.seen.keys() {
                            if let Some(s) = states.get(id).filter(|s| s.seen == now) {
                                flags[s.index] = SEES | TRACKS;
                                kept += 1;
                            }
                        }
                        for &index in moved {
                            let p = &probes[index];
                            let tracks = flags[index] & TRACKS != 0;
                            if p.id != v.entity_id
                                && sees(v, p, chunks, held, alias, Some(&mut touched))
                            {
                                if !tracks {
                                    flags[index] = SEES;
                                    starts.push(index);
                                }
                            } else if tracks {
                                flags[index] = 0;
                                kept -= 1;
                            }
                        }
                    }
                    for &idx in &touched {
                        held[idx] = 0;
                    }
                    touched.clear();
                    debug_assert!(
                        held.iter().all(|&v| v == 0),
                        "sparse held reset must leave all chunk entries zeroed"
                    );
                    // Usually the client still sees all it tracks.
                    let mut removed = Vec::new();
                    if kept != v.tracker.seen.len() {
                        let Tracker { seen, events, .. } = &mut *v.tracker;
                        seen.retain(|id, tracked| match states.get(id) {
                            Some(s) if s.seen == now && flags[s.index] & TRACKS != 0 => true,
                            other => {
                                if let (Some(gone), Some(s)) = (v.gone.as_deref_mut(), other) {
                                    gone.push(s.base);
                                }
                                removed.push(*id);
                                events.push(TrackEvent {
                                    start: false,
                                    entity: *id,
                                    tracked: Arc::clone(tracked),
                                });
                                false
                            }
                        });
                    }
                    if !removed.is_empty() {
                        if !v.tracker.held_moves.is_empty() {
                            for id in &removed {
                                v.tracker.held_moves.remove(id);
                            }
                        }
                        if !v.tracker.held_latest.is_empty() {
                            for &id in &removed {
                                super::hub::mob_flow::forget(&mut v.tracker.held_latest, id);
                            }
                        }
                        if !v.tracker.pending_general_snapshots.is_empty() {
                            for &id in &removed {
                                v.tracker.pending_general_snapshots.remove(&(id as u32));
                            }
                        }
                        v.out.push(
                            play::Clientbound::RemoveEntities(play::RemoveEntities {
                                ids: removed,
                            })
                            .encode()
                            .into(),
                        );
                    }
                    // A viewing client starts tracking no more than its viewed world holds.
                    if v.sources.is_some() {
                        let room = room.saturating_sub(v.tracker.seen.len());
                        for &index in starts.iter().skip(room) {
                            flags[index] = 0;
                        }
                        starts.truncate(room);
                    }
                }
            });
        }
        self.flags = flags;
        for starts in &starts {
            for &index in starts {
                self.pairs[index] = true;
            }
        }
        self.starts_scratch = starts;
        // The entities with something to send or someone to pair with: an unchanged leash
        // is all the pass below would do with the rest, which is nothing.
        let mut active = std::mem::take(&mut self.active_scratch);
        active.clear();
        active.extend((0..entities.len()).filter(|&index| !self.quiet[index] || self.pairs[index]));
        let apart = self.send_apart(viewers.len(), active.len());
        if self.send_runs() {
            self.send_two_phase(entities, riding, viewers, &active, apart, true);
        } else if apart {
            self.send_two_phase(entities, riding, viewers, &active, true, false);
        } else {
            self.send_in_order(entities, riding, viewers, &active);
        }
        self.active_scratch = active;
        // ChunkMap.removeEntity for the ones no longer in the level.
        if self.states.len() > stamped {
            self.states.retain(|s| s.seen == now);
        }
        self.trim();
    }

    /// One pass toward giving back a crowd's room. [`Self::tick`] makes its own;
    /// the hub makes one for a level nobody is sent, which runs no tick.
    pub fn trim(&mut self) {
        if self.slack.due(self.states.len(), self.states.room()) {
            self.give_back_room();
        }
    }

    /// How many entities the tracker has slots for.
    #[cfg(test)]
    pub(super) fn room(&self) -> usize {
        self.states.room()
    }

    /// Frees what the lists and tables sized by the number of entities hold past
    /// the ones here now. The next tick grows them to what it needs.
    fn give_back_room(&mut self) {
        self.states.compact();
        self.probes = Vec::new();
        self.chunks = Vec::new();
        self.chunk_index = Default::default();
        self.chunk_members = Vec::new();
        self.moved = Vec::new();
        self.is_moved = Vec::new();
        self.quiet = Vec::new();
        self.pairs = Vec::new();
        self.flags = Vec::new();
        self.starts_scratch = Vec::new();
        self.active_scratch = Vec::new();
        self.wanted_scratch = Vec::new();
        self.needs_scratch = Vec::new();
        self.made_scratch = Vec::new();
    }
}

mod send;
mod server_entity;
mod state;
mod tracker;
#[cfg(test)]
use send::{SEND_APART_ENTITIES, SEND_APART_VIEWERS};
use send::{apply_watches, head_sync_body, names_horizon_data, vanilla_metadata};
#[cfg(test)]
use server_entity::{encode, full_precision_required};
use server_entity::{override_blocks, section_of};
pub use state::changed_attributes;
#[cfg(test)]
pub(super) use state::{KEPT_ROOM, ROOM_WAIT};
pub use tracker::{CLIENT_ENTITY_BASE, CLIENT_ENTITY_MAX};
mod cells;
mod drop_stacks;
#[cfg(test)]
mod general_pair_tests;
#[cfg(test)]
mod late_pair_tests;
mod runs;
#[cfg(test)]
mod runs_tests;
use cells::sees;
#[cfg(test)]
mod cells_tests;
mod slab;

#[cfg(test)]
#[path = "entity/send_bench.rs"]
mod send_bench;

#[cfg(test)]
mod tests {
    use super::*;

    include!("entity/tests_sync.rs");
    include!("entity/tests_tracking.rs");
}
