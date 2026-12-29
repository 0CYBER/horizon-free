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

/// The attribute instances of `now` that differ from what `sent` held (an
/// instance is never removed: one that disappears is left as it was sent).
pub fn changed_attributes(
    now: &[AttributeSnapshot],
    sent: &[AttributeSnapshot],
) -> Vec<AttributeSnapshot> {
    now.iter()
        .filter(|a| {
            sent.iter()
                .find(|b| b.attribute == a.attribute)
                .is_none_or(|b| b != *a)
        })
        .cloned()
        .collect()
}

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

impl EntityState {
    fn reset_fields(&mut self, id: i32, uuid: u128, kind: &str) {
        self.id = id;
        self.uuid = uuid;
        self.kind.clear();
        self.kind.push_str(kind);
        self.position = [0.0; 3];
        (self.yaw, self.pitch, self.head_yaw) = (0.0, 0.0, 0.0);
        self.on_ground = false;
        self.velocity = [0.0; 3];
        self.acceleration_power = None;
        self.minecart_steps = None;
        self.data = 0;
        self.forced_meta = [0; 4];
        self.precise = false;
        self.vertical_collision = false;
        self.horizontal_collision = false;
        self.needs_sync = false;
        self.sync_position = false;
        self.stepped = false;
        self.idle = false;
        self.bare = false;
        self.leash = None;
        self.spectator = false;
        self.watching = false;
        self.hidden = None;
        self.tracking_range = None;
        self.general = false;
    }

    /// The entity `id` of type `kind` as a fresh state has it: at the origin,
    /// at rest, with no data, equipment or attributes. Keeps the allocations
    /// of the strings and vectors it held.
    pub fn reset(&mut self, id: i32, uuid: u128, kind: &str) {
        self.reset_fields(id, uuid, kind);
        self.meta.clear();
        self.defaults.clear();
        self.equipment.clear();
        self.attributes.clear();
    }

    /// Reset a state whose equipment and attributes will be overwritten in place.
    /// Their existing entries stay alive so their nested allocations can be reused.
    pub(crate) fn reset_reusing_equipment_and_attributes(
        &mut self,
        id: i32,
        uuid: u128,
        kind: &str,
    ) {
        self.reset_fields(id, uuid, kind);
        self.meta.clear();
        self.defaults.clear();
    }
}

/// Lists and tables with room for this many entities or fewer keep it.
pub(super) const KEPT_ROOM: usize = 4096;
/// The ticks a crowd must have been gone before its room is given back.
pub(super) const ROOM_WAIT: u32 = 200;

/// How long the room kept for entities has been far more than they need: a
/// crowd that has gone leaves its peak behind, which ordinary comings and
/// goings never do.
#[derive(Default)]
struct Slack(u32);

impl Slack {
    /// One tick with `used` entities in room for `room`: whether to give it back now.
    fn due(&mut self, used: usize, room: usize) -> bool {
        if room <= KEPT_ROOM || used > room / 4 {
            self.0 = 0;
            return false;
        }
        self.0 += 1;
        if self.0 < ROOM_WAIT {
            return false;
        }
        self.0 = 0;
        true
    }
}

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

impl States {
    /// Start a new tick's states.
    pub fn clear(&mut self) {
        self.drops.next_tick();
        if self.slack.due(self.len, self.list.len()) {
            self.shrink_to_fit();
        }
        self.len = 0;
    }
    /// The next entity's state, reset (`EntityState::reset`).
    pub fn add(&mut self, id: i32, uuid: u128, kind: &str) -> &mut EntityState {
        if self.len == self.list.len() {
            self.list.push(EntityState::default());
        }
        if self.len == self.resolved.len() {
            self.resolved.push(None);
        }
        let e = &mut self.list[self.len];
        self.len += 1;
        e.reset(id, uuid, kind);
        e
    }
    pub fn push(&mut self, e: EntityState) {
        match self.list.get_mut(self.len) {
            Some(slot) => *slot = e,
            None => self.list.push(e),
        }
        if self.len == self.resolved.len() {
            self.resolved.push(None);
        } else {
            // A pushed state's UUID is not one `resolve_uuids` resolved.
            self.resolved[self.len] = None;
        }
        self.len += 1;
    }
    /// Sets each non-bare state's `uuid` to `resolve(id)`, reusing the UUID the
    /// slot's previous occupant resolved when it was the same entity id.
    pub fn resolve_uuids(&mut self, mut resolve: impl FnMut(u32) -> u128) {
        for (slot, e) in self.list[..self.len].iter_mut().enumerate() {
            if e.bare {
                continue;
            }
            if let Some((id, uuid)) = self.resolved.get(slot).copied().flatten()
                && id == e.id
            {
                e.uuid = uuid;
                continue;
            }
            e.uuid = resolve(e.id as u32);
            if let Some(entry) = self.resolved.get_mut(slot) {
                *entry = Some((e.id, e.uuid));
            }
        }
    }
    /// Drops the states past this tick's, which are kept for the next ones to be written over:
    /// after a larger view they are the entities that left with it (#19332).
    pub fn shrink_to_fit(&mut self) {
        self.drops = Default::default();
        self.list.truncate(self.len);
        self.list.shrink_to_fit();
        self.resolved.truncate(self.len);
        self.resolved.shrink_to_fit();
    }
    pub fn as_slice(&self) -> &[EntityState] {
        &self.list[..self.len]
    }
    pub fn as_mut_slice(&mut self) -> &mut [EntityState] {
        // A caller may replace the stack in any exported drop's metadata.
        self.drops.forget_exported();
        &mut self.list[..self.len]
    }
}

impl Extend<EntityState> for States {
    fn extend<I: IntoIterator<Item = EntityState>>(&mut self, states: I) {
        for e in states {
            self.push(e);
        }
    }
}

/// `AbstractArrow`: every update sends its position and rotation.
fn is_arrow(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident"
    )
}

/// `LivingEntity.isFallFlying`: bit 7 of `DATA_SHARED_FLAGS_ID`, which only
/// a living entity's glide sets.
fn fall_flying(e: &EntityState) -> bool {
    e.meta
        .iter()
        .any(|(index, _, v)| *index == 0 && matches!(v, Value::Byte(f) if *f as u8 & 0x80 != 0))
}

/// `AbstractHurtingProjectile.accelerationPower` by entity type (0.1, 0.0 for
/// a wind charge), sent with each velocity update; what a state that carries
/// none of its own falls back to.
fn acceleration_power(kind: &str) -> Option<f64> {
    match kind {
        "minecraft:fireball"
        | "minecraft:small_fireball"
        | "minecraft:dragon_fireball"
        | "minecraft:wither_skull" => Some(0.1),
        "minecraft:wind_charge" | "minecraft:breeze_wind_charge" => Some(0.0),
        _ => None,
    }
}

/// Who rides what this tick (`Entity.getPassengers`, `isPassenger`).
#[derive(Default)]
pub struct Riding {
    /// Each vehicle's passengers, in order.
    pub passengers: crate::fast_hash::FxHashMap<i32, Vec<i32>>,
    /// Each passenger's vehicle.
    pub vehicle: crate::fast_hash::FxHashMap<i32, i32>,
}

impl Riding {
    pub fn clear(&mut self) {
        self.passengers.clear();
        self.vehicle.clear();
    }
    /// `passenger` rides `vehicle`, after the ones already riding it.
    pub fn add(&mut self, vehicle: i32, passenger: i32) {
        self.passengers.entry(vehicle).or_default().push(passenger);
        self.vehicle.insert(passenger, vehicle);
    }
    pub fn passengers(&self, id: i32) -> &[i32] {
        self.passengers.get(&id).map_or(&[], Vec::as_slice)
    }
    fn set_passengers(&self, vehicle: i32) -> play::Clientbound {
        play::Clientbound::SetPassengers(SetPassengers {
            vehicle,
            passengers: self.passengers(vehicle).to_vec(),
        })
    }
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

/// SectionPos.of(entity).
fn section_of(position: [f64; 3]) -> [i32; 3] {
    position.map(|v| (v.floor() as i32) >> 4)
}

/// VecDeltaCodec.encode.
fn encode(v: f64) -> i64 {
    horizon_core::jmath::round(v * 4096.0)
}

/// `VecDeltaCodec.tryEncode`: the path as deltas from `base`, a stepped one
/// step by step from the step before; None when a delta is too big for a short.
fn try_encode(base: [f64; 3], path: &PositionPath) -> Option<VecDelta> {
    let delta = |from: [f64; 3], to: [f64; 3]| {
        let d = [0, 1, 2].map(|k| encode(to[k]) - encode(from[k]));
        d.iter()
            .all(|v| i16::try_from(*v).is_ok())
            .then(|| d.map(|v| v as i16))
    };
    match path {
        PositionPath::Linear(p) => delta(base, *p).map(VecDelta::Linear),
        PositionPath::Stepped(steps, start_immediately) => {
            let mut from = base;
            let mut out = Vec::with_capacity(steps.len());
            for (p, ticks) in steps {
                out.push((delta(from, *p)?, *ticks));
                from = *p;
            }
            Some(VecDelta::Stepped(out, *start_immediately))
        }
    }
}

/// `VecDelta.hasDeltaX` and `hasDeltaZ` (any step's, for a stepped delta), as
/// the nonzero x and z `full_precision_required` reads.
fn delta_axes(delta: &VecDelta) -> [i64; 3] {
    match delta {
        VecDelta::Linear(d) => d.map(i64::from),
        VecDelta::Stepped(steps, _) => [
            i64::from(steps.iter().any(|(d, _)| d[0] != 0)),
            0,
            i64::from(steps.iter().any(|(d, _)| d[2] != 0)),
        ],
    }
}

/// `ServerEntity.isFullPrecisionEncodingRequired`: an item whose last move was
/// stopped by a block rests where the collision solver left it, which is not on
/// the 1/4096 grid a delta decodes to; vanilla sends its exact position instead.
/// The axis pairs are vanilla's own: a vertical stop looks at x and z, a
/// horizontal one at z and x.
fn full_precision_required(e: &EntityState, delta: [i64; 3]) -> bool {
    if e.kind != "minecraft:item" {
        return false;
    }
    let loss = |v: f64| encode(v) as f64 / 4096.0 - v;
    let vertical =
        delta[0] != 0 && loss(e.position[0]) != 0.0 || delta[2] != 0 && loss(e.position[2]) != 0.0;
    let horizontal =
        delta[0] != 0 && loss(e.position[2]) != 0.0 || delta[2] != 0 && loss(e.position[0]) != 0.0;
    e.vertical_collision && vertical || e.horizontal_collision && horizontal
}

/// Where a client is told entity `e` at `at` is: a boat's or a raft's height on the 1/4096 grid
/// its relative moves keep to. Told the exact height instead, as vanilla does after every 400
/// ticks, the copy of a boat at rest on the water could rise by less than a step, and whoever
/// stood on it dropped through it.
fn standable(e: &EntityState, at: [f64; 3]) -> [f64; 3] {
    if e.kind.ends_with("_boat") || e.kind.ends_with("_raft") {
        return [at[0], encode(at[1]) as f64 / 4096.0, at[2]];
    }
    at
}

/// A mod's tracking range in whole blocks, rounded up; a range that is not finite or is negative
/// counts as none.
fn override_blocks(blocks: Option<f64>) -> Option<i32> {
    blocks
        .filter(|b| b.is_finite() && *b >= 0.0)
        .map(|b| b.min(1_000_000.0).ceil() as i32)
}

/// The shared `kind` string of a `Tracked`: kinds repeat for nearly every
/// entity (thousands of items, hundreds of zombies), so each distinct kind
/// keeps one allocation for the process instead of one per entity.
fn intern_kind(kind: &str) -> Arc<str> {
    use std::sync::{Mutex, OnceLock};
    static KINDS: OnceLock<Mutex<std::collections::HashMap<Arc<str>, Arc<str>>>> = OnceLock::new();
    let mut kinds = KINDS
        .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(kind) = kinds.get(kind) {
        return Arc::clone(kind);
    }
    let kind = Arc::from(kind);
    kinds.insert(Arc::clone(&kind), Arc::clone(&kind));
    kind
}

impl ServerEntity {
    /// The tracking range in blocks: a mod's, or the type's chunks (in `i64`
    /// so wide declared ranges scale before clamping).
    fn range_blocks(&self) -> i64 {
        self.range_override
            .map_or(i64::from(self.range) * 16, i64::from)
    }
    /// `new ServerEntity`: the entity as it is when it joins the level.
    fn new(e: &EntityState, kind: Option<i32>, riding: &Riding) -> Self {
        Self::new_after(e, kind, riding, None)
    }

    fn new_after(
        e: &EntityState,
        kind: Option<i32>,
        riding: &Riding,
        previous: Option<&Self>,
    ) -> Self {
        // Consecutive arrivals often share a type (a sheet of falling sand).
        // Reuse only its interned name and type defaults, never an entity's range override.
        let (name, (range, interval, track_deltas)) = match previous {
            Some(s) if s.general == e.general && s.tracked.kind.as_ref() == e.kind => (
                Arc::clone(&s.tracked.kind),
                (s.range, s.interval, s.track_deltas),
            ),
            _ => {
                let settings = if e.general {
                    tracking::general(&e.kind).unwrap_or((5, 3, true))
                } else {
                    tracking::settings(&e.kind)
                };
                (intern_kind(&e.kind), settings)
            }
        };
        Self {
            tracked: Arc::new(Tracked {
                uuid: e.uuid,
                kind: name,
            }),
            kind: if e.general { None } else { kind },
            range,
            range_override: override_blocks(e.tracking_range),
            interval,
            track_deltas,
            arrow: !e.general && is_arrow(&e.kind),
            power: if e.general {
                None
            } else {
                e.acceleration_power.or_else(|| acceleration_power(&e.kind))
            },
            base: e.position,
            rotation: (pack_degrees(e.pitch), pack_degrees(e.yaw)),
            head: pack_degrees(e.head_yaw),
            velocity: e.velocity,
            minecart_steps: e.minecart_steps.clone().map(Box::new),
            tracked_steps: None,
            ticks_since_step: -1,
            meta: e.meta.clone(),
            equipment: e.equipment.clone(),
            attributes: e.attributes.clone(),
            was_on_ground: e.on_ground,
            tick: 0,
            teleport_delay: 0,
            passengers: (!riding.passengers(e.id).is_empty())
                .then(|| Box::new(riding.passengers(e.id).to_vec())),
            was_riding: false,
            leash: e.leash,
            seen: 0,
            index: 0,
            added: true,
            section: section_of(e.position),
            spectator: e.spectator,
            watching: e.watching,
            hidden: e.hidden,
            general: e.general,
        }
    }

    /// Where the clients tracking it have it now.
    fn last_sent(&self) -> LastSent {
        LastSent {
            position: self.base,
            velocity: self.velocity,
            rotation: self.rotation,
            head: self.head,
        }
    }

    /// Encode the pairing packets for this entity: `horizon:general_entity` for
    /// a general row, or vanilla `AddEntity` for ordinary types, introduced at
    /// `at`. Returns `None` if the entity cannot be paired (unknown vanilla type
    /// or unencodable general spawn), in which case no client tracks it.
    fn pairing_bodies(
        &self,
        e: &EntityState,
        at: LastSent,
        riding: &Riding,
        packets: &mut Vec<play::Clientbound>,
    ) -> Option<Bodies> {
        packets.clear();
        if self.general {
            let spawn = horizon_protocol::general_entity::Message::Spawn(
                horizon_protocol::general_entity::Spawn {
                    id: e.id,
                    uuid: e.uuid,
                    kind: e.kind.clone(),
                    position: at.position,
                    yaw: e.yaw,
                    pitch: e.pitch,
                    velocity: at.velocity,
                },
            );
            let data = match horizon_protocol::general_entity::encode(&spawn) {
                Ok(data) => data,
                Err(err) => {
                    log::debug!(
                        "Horizon: general entity spawn not sent for {} ({}): {err}",
                        e.id,
                        e.kind
                    );
                    return None;
                }
            };
            packets.push(play::Clientbound::CustomPayload(
                horizon_protocol::packets::custom_payload::CustomPayload {
                    channel: horizon_protocol::general_entity::CHANNEL.into(),
                    data,
                },
            ));
            if !self.meta.is_empty() {
                packets.push(play::Clientbound::SetEntityData(SetEntityData {
                    id: e.id,
                    values: self.meta.clone(),
                }));
            }
            if !riding.passengers(e.id).is_empty() {
                packets.push(riding.set_passengers(e.id));
            }
            if let Some(&vehicle) = riding.vehicle.get(&e.id) {
                packets.push(riding.set_passengers(vehicle));
            }
            if let Some(dest) = e.leash {
                packets.push(play::Clientbound::SetEntityLink(SetEntityLink {
                    source: e.id,
                    dest,
                }));
            }
            return Some(Bodies::of(packets));
        }
        let kind = self.kind?;
        self.pairing(e, at, kind, riding, packets);
        Some(Bodies::of(packets))
    }

    /// ServerEntity.sendPairingData: the packets that introduce the entity
    /// to a client that starts tracking it, at the place, rotation and motion
    /// `at` last sent (`ClientboundAddEntityPacket(entity, serverEntity, data)`):
    /// the next relative move counts from there for this client too.
    fn pairing(
        &self,
        e: &EntityState,
        at: LastSent,
        kind: i32,
        riding: &Riding,
        out: &mut Vec<play::Clientbound>,
    ) {
        out.push(play::Clientbound::AddEntity(AddEntity {
            id: e.id,
            uuid: e.uuid,
            kind,
            position: standable(e, at.position),
            velocity: at.velocity,
            pitch: at.rotation.0,
            yaw: at.rotation.1,
            head_yaw: at.head,
            data: e.data,
        }));
        if !self.meta.is_empty() {
            out.push(play::Clientbound::SetEntityData(SetEntityData {
                id: e.id,
                values: self.meta.clone(),
            }));
        }
        // getSyncableAttributes: the instances as they are now.
        if !e.attributes.is_empty() {
            out.push(play::Clientbound::UpdateAttributes(UpdateAttributes {
                id: e.id,
                values: e.attributes.clone(),
            }));
        }
        if !self.equipment.is_empty() {
            out.push(play::Clientbound::SetEquipment(SetEquipment {
                id: e.id,
                slots: self.equipment.clone(),
            }));
        }
        if !riding.passengers(e.id).is_empty() {
            out.push(riding.set_passengers(e.id));
        }
        if let Some(&vehicle) = riding.vehicle.get(&e.id) {
            out.push(riding.set_passengers(vehicle));
        }
        // A leashed entity: who holds its lead.
        if let Some(dest) = e.leash {
            out.push(play::Clientbound::SetEntityLink(SetEntityLink {
                source: e.id,
                dest,
            }));
        }
    }

    /// `SteppedInterpolationTracker.addStep`: a step at `position` with the
    /// ticks since the last one, if any passed.
    fn add_step(&mut self, position: [f64; 3]) {
        if self.ticks_since_step > 0 {
            self.tracked_steps
                .get_or_insert_with(|| Box::new(Vec::new()))
                .push((position, self.ticks_since_step));
            self.ticks_since_step = 0;
        }
    }

    /// Changes since the last update (ServerEntity.sendChanges): movement and
    /// rotation every update interval (positions at least every 60 ticks, a
    /// full position sync every 400 or when the entity lands or leaves the
    /// ground), velocity for types that track it, changed data at once.
    fn send_changes(&mut self, e: &EntityState, riding: &Riding, out: &mut Vec<play::Clientbound>) {
        if let Some(steps) = &e.minecart_steps {
            self.minecart_steps
                .get_or_insert_with(|| Box::new(Vec::new()))
                .extend_from_slice(steps);
        } else if let Some(steps) = &mut self.minecart_steps {
            steps.clear();
        }
        let passengers = riding.passengers(e.id);
        let held: &[i32] = self.passengers.as_ref().map_or(&[], |p| p.as_slice());
        // Not `!=`: that is a `memcmp`, which on two empty slices (nearly every
        // entity) costs AVX-512 CPUs a suppressed fault each time.
        if !passengers.iter().eq(held) {
            out.push(riding.set_passengers(e.id));
            self.passengers
                .get_or_insert_with(|| Box::new(Vec::new()))
                .clear();
            self.passengers
                .as_mut()
                .expect("just inserted")
                .extend_from_slice(passengers);
        }
        self.send_leash(e, out);
        // SteppedInterpolationTracker.updateTracking: a tick more since the
        // last step, and a step where the entity bounced (Entity.syncPosition,
        // which only living entities' movement sets).
        if e.stepped {
            self.ticks_since_step += 1;
            if e.sync_position {
                self.add_step(e.position);
            }
        }
        // ServerEntity.sendChanges: a bounce moves the update clock onto its next
        // send tick (UpdateInterval.nextInterval; 0 for NEVER), so it goes out now.
        if e.sync_position {
            self.tick = self
                .tick
                .checked_div(self.interval)
                .map_or(0, |n| (n + 1) * self.interval);
        }
        // SynchedEntityData.isDirty: once for every client.
        let dirty = e.meta != self.meta || e.forced_meta != [0; 4];
        let due = self.interval != 0 && self.tick.is_multiple_of(self.interval);
        if due || dirty || e.needs_sync {
            let rotation = (pack_degrees(e.pitch), pack_degrees(e.yaw));
            let turned = |a: i8, b: i8| (i32::from(a) - i32::from(b)).abs() >= 1;
            let rotate = self.arrow
                || turned(rotation.1, self.rotation.1)
                || turned(rotation.0, self.rotation.0);
            if riding.vehicle.contains_key(&e.id) {
                // A passenger: its rotation alone (its vehicle places it).
                if rotate {
                    out.push(play::Clientbound::MoveEntityRot(MoveEntityRot(
                        MoveEntity {
                            id: e.id,
                            delta: None,
                            rotation: Some((rotation.1, rotation.0)),
                            on_ground: e.on_ground,
                        },
                    )));
                    self.rotation = rotation;
                }
                // interpolationTracker.clear: a passenger's steps are never sent.
                if let Some(steps) = &mut self.tracked_steps {
                    steps.clear();
                }
                self.ticks_since_step = 0;
                self.base = e.position;
                self.was_riding = true;
                self.send_dirty(e, dirty, out);
                self.send_head(e, out);
                self.tick += 1;
                self.send_equipment(e, out);
                return;
            }
            if e.minecart_steps.is_some() {
                self.send_dirty(e, dirty, out);
                self.send_minecart(e, rotation, rotate, out);
                self.send_head(e, out);
                self.tick += 1;
                self.send_equipment(e, out);
                return;
            }
            self.teleport_delay += 1;
            let d: f64 = (0..3).map(|k| (e.position[k] - self.base[k]).powi(2)).sum();
            let send_position = self.arrow || d >= 7.629_394_5e-6 || self.tick.is_multiple_of(60);
            // SteppedInterpolationTracker.getPositionPath, then clear: the
            // current position is the last step of a bounced path.
            if e.stepped {
                self.add_step(e.position);
            }
            let path = if self
                .tracked_steps
                .as_ref()
                .is_none_or(|steps| steps.is_empty())
            {
                PositionPath::Linear(e.position)
            } else {
                PositionPath::Stepped(
                    self.tracked_steps
                        .take()
                        .map_or_else(Vec::new, |steps| *steps),
                    e.needs_sync,
                )
            };
            self.ticks_since_step = 0;
            let sync = EntityPositionSync {
                id: e.id,
                path: match &path {
                    PositionPath::Linear(at) => PositionPath::Linear(standable(e, *at)),
                    stepped => stepped.clone(),
                },
                yaw: e.yaw,
                pitch: e.pitch,
                head_yaw: e.head_yaw,
                on_ground: e.on_ground,
            };
            // ServerEntity.createMovePacket.
            let packet = if e.precise
                || self.teleport_delay > 400
                || self.was_riding
                || self.was_on_ground != e.on_ground
            {
                self.was_on_ground = e.on_ground;
                self.teleport_delay = 0;
                self.was_riding = false;
                Some(play::Clientbound::EntityPositionSync(sync))
            } else if send_position {
                let delta = try_encode(self.base, &path)
                    .filter(|d| !full_precision_required(e, delta_axes(d)));
                if let Some(delta) = delta {
                    let m = MoveEntity {
                        id: e.id,
                        delta: Some(delta),
                        rotation: rotate.then_some((rotation.1, rotation.0)),
                        on_ground: e.on_ground,
                    };
                    Some(if rotate {
                        play::Clientbound::MoveEntityPosRot(MoveEntityPosRot(m))
                    } else {
                        play::Clientbound::MoveEntityPos(MoveEntityPos(m))
                    })
                } else {
                    Some(play::Clientbound::EntityPositionSync(sync))
                }
            } else if rotate {
                Some(play::Clientbound::MoveEntityRot(MoveEntityRot(
                    MoveEntity {
                        id: e.id,
                        delta: None,
                        rotation: Some((rotation.1, rotation.0)),
                        on_ground: e.on_ground,
                    },
                )))
            } else {
                None
            };
            // `|| entity instanceof LivingEntity l && l.isFallFlying()`: a
            // gliding player's motion goes out though players don't track it.
            if self.track_deltas || e.needs_sync || fall_flying(e) {
                let diff: f64 = (0..3)
                    .map(|k| (e.velocity[k] - self.velocity[k]).powi(2))
                    .sum();
                let still = e.velocity.iter().all(|v| *v == 0.0);
                if diff > 1.0e-7 || diff > 0.0 && still {
                    self.velocity = e.velocity;
                    let motion = play::Clientbound::SetEntityMotion(SetEntityMotion {
                        id: e.id,
                        velocity: e.velocity,
                    });
                    match e.acceleration_power.or(self.power) {
                        // A bundle: the motion and the projectile's power.
                        Some(power) => out.extend([
                            play::Clientbound::BundleDelimiter(horizon_protocol::packets::Empty),
                            motion,
                            play::Clientbound::ProjectilePower(play::ProjectilePower {
                                id: e.id,
                                power,
                            }),
                            play::Clientbound::BundleDelimiter(horizon_protocol::packets::Empty),
                        ]),
                        None => out.push(motion),
                    }
                }
            }
            if let Some(packet) = packet {
                let (position, rotated) = match &packet {
                    play::Clientbound::EntityPositionSync(_)
                    | play::Clientbound::MoveEntityPosRot(_) => (true, true),
                    play::Clientbound::MoveEntityPos(_) => (true, false),
                    _ => (false, true),
                };
                out.push(packet);
                if position {
                    self.base = e.position;
                }
                if rotated {
                    self.rotation = rotation;
                }
            }
            self.send_dirty(e, dirty, out);
            self.send_head(e, out);
        }
        self.tick += 1;
        self.send_equipment(e, out);
    }

    /// Leashable.setLeashedTo / dropLeash: sendToTrackingPlayers at once.
    fn send_leash(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        if e.leash != self.leash {
            out.push(play::Clientbound::SetEntityLink(SetEntityLink {
                source: e.id,
                dest: e.leash.unwrap_or(0),
            }));
            self.leash = e.leash;
        }
    }

    /// ServerEntity.handleMinecartPosRot: send every recorded substep in order.
    /// Only an empty queue uses the fallback endpoint (e.g. a stationary cart
    /// teleported by a command); this never replaces a curved track's steps.
    fn send_minecart(
        &mut self,
        e: &EntityState,
        rotation: (i8, i8),
        rotate: bool,
        out: &mut Vec<play::Clientbound>,
    ) {
        if self
            .minecart_steps
            .as_ref()
            .is_none_or(|steps| steps.is_empty())
        {
            let distance: f64 = (0..3).map(|k| (e.position[k] - self.base[k]).powi(2)).sum();
            let motion: f64 = (0..3)
                .map(|k| (e.velocity[k] - self.velocity[k]).powi(2))
                .sum();
            if distance >= 7.629_394_531_25e-6
                || self.tick.is_multiple_of(60)
                || rotate
                || motion > 1.0e-7
            {
                self.minecart_steps
                    .get_or_insert_with(|| Box::new(Vec::new()))
                    .push(play::MinecartStep {
                        position: e.position,
                        movement: e.velocity,
                        yaw: rotation.1,
                        pitch: rotation.0,
                        weight: 1.0,
                    });
            }
        }
        if self
            .minecart_steps
            .as_ref()
            .is_some_and(|steps| !steps.is_empty())
        {
            out.push(play::Clientbound::MoveMinecartAlongTrack(
                play::MoveMinecartAlongTrack {
                    id: e.id,
                    steps: std::mem::take(&mut self.minecart_steps)
                        .map_or(Vec::new(), |steps| *steps),
                },
            ));
        }
        // Vanilla updates these even when no packet was needed; its
        // lastSentMovement is deliberately unchanged in this branch.
        self.rotation = rotation;
        self.base = e.position;
    }

    /// ServerEntity.sendDirtyEntityData: the changed entity data, then the
    /// attribute instances that changed since they were last sent
    /// (`AttributeMap.getAttributesToSync`).
    fn send_dirty(&mut self, e: &EntityState, dirty: bool, out: &mut Vec<play::Clientbound>) {
        if dirty {
            let mut changed: Vec<_> = e
                .meta
                .iter()
                .filter(|m| {
                    e.forced_meta[usize::from(m.0) / 64] & (1 << (m.0 % 64)) != 0
                        || !self.meta.contains(m)
                })
                .cloned()
                .collect();
            // A value back at its default is left out of the state, but the
            // clients still hold the old one: Entity's shared flags and pose go
            // back to 0 (a player standing up again, a mob no longer on fire),
            // a sleeper's bed to none, an item frame's item to empty and its
            // rotation to 0 (ItemFrame.DATA_ITEM and DATA_ROTATION).
            let frame = e.kind.ends_with("item_frame");
            for (index, kind, _) in &self.meta {
                let default = match (*index, *kind) {
                    (0, serializer::BYTE) => Value::Byte(0),
                    // Entity.DATA_NO_GRAVITY, shared with falling blocks.
                    (5, serializer::BOOLEAN) => Value::Bool(false),
                    (6, serializer::POSE) => Value::Id(0),
                    (14, serializer::OPTIONAL_BLOCK_POS) => Value::OptPos(None),
                    (9, serializer::ITEM_STACK) if frame => Value::Item(None),
                    (10, serializer::INT) if frame => Value::Int(0),
                    _ => match e.defaults.iter().find(|d| (d.0, d.1) == (*index, *kind)) {
                        Some(d) => d.2.clone(),
                        None => continue,
                    },
                };
                if !e.meta.iter().any(|m| m.0 == *index) {
                    changed.push((*index, *kind, default));
                }
            }
            if e.forced_meta != [0; 4] {
                for default in &e.defaults {
                    let index = usize::from(default.0);
                    if e.forced_meta[index / 64] & (1 << (index % 64)) != 0
                        && !e.meta.iter().any(|m| m.0 == default.0)
                        && !changed.iter().any(|m| m.0 == default.0)
                    {
                        changed.push(default.clone());
                    }
                }
            }
            if !changed.is_empty() {
                out.push(play::Clientbound::SetEntityData(SetEntityData {
                    id: e.id,
                    values: changed,
                }));
            }
            self.meta.clone_from(&e.meta);
        }
        if e.attributes != self.attributes {
            let changed = changed_attributes(&e.attributes, &self.attributes);
            if !changed.is_empty() {
                out.push(play::Clientbound::UpdateAttributes(UpdateAttributes {
                    id: e.id,
                    values: changed,
                }));
            }
            self.attributes.clone_from(&e.attributes);
        }
    }

    fn send_head(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        let head = pack_degrees(e.head_yaw);
        if (i32::from(head) - i32::from(self.head)).abs() >= 1 {
            out.push(play::Clientbound::RotateHead(RotateHead {
                id: e.id,
                head_yaw: head,
            }));
            self.head = head;
        }
    }

    /// LivingEntity.detectEquipmentUpdates: changed slots every tick.
    fn send_equipment(&mut self, e: &EntityState, out: &mut Vec<play::Clientbound>) {
        if e.equipment != self.equipment {
            // Cleared slots are sent as empty stacks.
            let mut slots: Vec<(u8, Option<Stack>)> = e
                .equipment
                .iter()
                .filter(|m| !self.equipment.contains(m))
                .cloned()
                .collect();
            for (slot, _) in &self.equipment {
                if !e.equipment.iter().any(|(k, _)| k == slot) {
                    slots.push((*slot, None));
                }
            }
            if !slots.is_empty() {
                out.push(play::Clientbound::SetEquipment(SetEquipment {
                    id: e.id,
                    slots,
                }));
            }
            self.equipment.clone_from(&e.equipment);
        }
    }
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

/// Where the ids of a client's fake entities start: far above any id the level hands out.
pub const CLIENT_ENTITY_BASE: i32 = 1 << 30;
/// The most fake entities one client may hold.
pub const CLIENT_ENTITY_MAX: usize = 4096;
/// The most entities hidden from one client between two of its sweeps that drop only their own cells
/// (`Tracker::hide_added`); past it every cell is dropped.
const HIDE_ADDED_MAX: usize = 1024;

impl Tracker {
    /// Keeps `values` over the data the game sends this client for the entity `uuid`, or lets go
    /// of them (`None`). Whether this client had values kept for it.
    pub fn watch_entity_data(&mut self, uuid: u128, values: Option<Vec<(u8, i32, Value)>>) -> bool {
        match values {
            Some(values) => self.watches.insert(uuid, values).is_some(),
            None => self.watches.remove(&uuid).is_some(),
        }
    }
    /// A new id for a fake entity of this client, or none while it holds the most it may.
    pub fn client_entity_add(&mut self) -> Option<i32> {
        if self.client_entities.len() >= CLIENT_ENTITY_MAX {
            return None;
        }
        loop {
            let id = CLIENT_ENTITY_BASE + (self.client_entity_next & ((1 << 29) - 1)) as i32;
            self.client_entity_next = self.client_entity_next.wrapping_add(1);
            if self.client_entities.insert(id) {
                return Some(id);
            }
        }
    }
    /// Whether this client holds the fake entity `id`.
    pub fn client_entity_held(&self, id: i32) -> bool {
        self.client_entities.contains(&id)
    }
    /// Forgets the fake entity `id`; whether this client held it.
    pub fn client_entity_drop(&mut self, id: i32) -> bool {
        self.client_entities.remove(&id)
    }
    /// Sets the node-hidden players this client's player may see; true when that changed.
    pub fn set_sees_hidden(&mut self, players: crate::fast_hash::FxHashSet<u128>) -> bool {
        let changed = *self.sees_hidden != players;
        if changed {
            self.sees_hidden = Arc::new(players);
        }
        changed
    }
    /// The set itself: another one whenever it changed.
    pub(super) fn node_grants(&self) -> &Arc<crate::fast_hash::FxHashSet<u128>> {
        &self.sees_hidden
    }
    /// `uuid` is hidden by another node than the one its place in the set was granted for.
    pub(super) fn forget_node_grant(&mut self, uuid: u128) {
        if self.sees_hidden.contains(&uuid) {
            Arc::make_mut(&mut self.sees_hidden).remove(&uuid);
        }
    }
    /// Whether this client's player may see `uuid`, a player hidden by a permission node.
    pub fn sees_hidden(&self, uuid: u128) -> bool {
        self.sees_hidden.contains(&uuid)
    }
    /// Hides the entity `uuid` from this client (`false`: it already was), or shows it
    /// again (`false`: it was not hidden). The next sweep pairs or unpairs it.
    pub fn set_entity_hidden(&mut self, uuid: u128, hidden: bool) -> bool {
        if hidden {
            let added = self.hidden.insert(uuid);
            if added {
                self.note_hidden(uuid);
            }
            added
        } else {
            self.hidden.remove(&uuid)
        }
    }
    /// Notes `uuid` as hidden since the last sweep; past [`HIDE_ADDED_MAX`] of them
    /// (a cap that hides thousands at once, a client that is not swept) every cell is dropped instead.
    fn note_hidden(&mut self, uuid: u128) {
        if self.verified.is_empty() {
            return;
        }
        if self.hide_added.len() >= HIDE_ADDED_MAX {
            self.verified.clear();
            self.hide_added.clear();
        } else {
            self.hide_added.push(uuid);
        }
    }
    /// Whether a native mod hid the entity `uuid` from this client.
    pub fn entity_hidden(&self, uuid: u128) -> bool {
        self.hidden.contains(&uuid)
    }
    /// The bytes of its tables, from their capacities.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.seen.capacity() * (size_of::<(i32, Arc<Tracked>)>() + 1)
            + self.pending_general_snapshots.capacity() * (size_of::<u32>() + 1)
            + self.events.capacity() * size_of::<TrackEvent>()
    }
    pub fn is_tracking(&self, id: i32) -> bool {
        self.seen.contains_key(&id)
    }
    pub fn ids(&self) -> Vec<i32> {
        self.seen.keys().copied().collect()
    }
    /// Stop tracking everything without a packet: the caller removes them
    /// from the client.
    pub fn clear(&mut self) {
        self.verified.clear();
        self.hide_added.clear();
        self.held_moves.clear();
        self.held_latest.clear();
        self.pending_general_snapshots.clear();
        let events = &mut self.events;
        events.extend(self.seen.drain().map(|(entity, tracked)| TrackEvent {
            start: false,
            entity,
            tracked,
        }));
    }
    /// The network id of the tracked entity `uuid`, when this client has it.
    pub fn id_of(&self, uuid: u128) -> Option<i32> {
        self.seen
            .iter()
            .find(|(_, t)| t.uuid == uuid)
            .map(|(id, _)| *id)
    }

    /// Stop tracking `id` without a packet: the caller removes it from the
    /// client, and the next tick pairs it again if it is still in range.
    pub fn forget(&mut self, id: i32) -> bool {
        let Some(tracked) = self.seen.remove(&id) else {
            return false;
        };
        self.verified.clear();
        self.held_moves.remove(&id);
        super::hub::mob_flow::forget(&mut self.held_latest, id);
        self.pending_general_snapshots.remove(&(id as u32));
        self.events.push(TrackEvent {
            start: false,
            entity: id,
            tracked,
        });
        true
    }
    pub fn len(&self) -> usize {
        self.seen.len()
    }
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
    /// Whether [`Self::take_events`] has any starts or stops to give.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }
    /// The starts and stops since the last call, in order.
    pub fn take_events(&mut self) -> Vec<TrackEvent> {
        std::mem::take(&mut self.events)
    }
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

/// The isolated send benchmark regresses at 120 viewers, but consistently improves
/// 400-viewer crowds on two and four cores (docs/performance/tracker-send.md).
const SEND_APART_VIEWERS: usize = 400;
const SEND_APART_ENTITIES: usize = 400;

/// The client sees the entity this tick, and already tracked it.
const SEES: u8 = 1;
const TRACKS: u8 = 2;

/// Synched entity data with no counterpart a vanilla client can decode.
fn names_horizon_data(data: &SetEntityData) -> bool {
    data.values.iter().any(|(_, _, value)| match value {
        Value::VillagerType(_) => true,
        Value::Particles(list) => list.iter().any(Particle::horizon_only),
        _ => false,
    })
}

/// Omit a Horizon-only outfit name. An effect particle list still goes out,
/// so a vanilla client loses the swirls that a mod's particle replaced.
fn vanilla_metadata(data: &SetEntityData) -> Option<super::Body> {
    let values: Vec<_> = data
        .values
        .iter()
        .filter_map(|(index, kind, value)| {
            let value = match value {
                Value::VillagerType(_) => return None,
                Value::Particles(list) => {
                    Value::Particles(list.iter().filter(|p| !p.horizon_only()).cloned().collect())
                }
                _ => value.clone(),
            };
            Some((*index, *kind, value))
        })
        .collect();
    (!values.is_empty()).then(|| {
        super::Body::shared(
            play::Clientbound::SetEntityData(SetEntityData {
                id: data.id,
                values,
            })
            .encode(),
        )
    })
}

/// Puts the data a native mod keeps for this client (`Tracker::watches`) over what the tick
/// sent it from `from` on: each `SetEntityData` of a watched entity gets the kept entries
/// (replacing the same index), and a pairing that sent none gets one after its `AddEntity`.
fn apply_watches(v: &mut Viewer, from: usize) {
    use horizon_protocol::{buf::Reader, ids::play::clientbound as ids};
    // A run is several packets: the watches below rule on one packet at a time, so this
    // client's tail (almost no client has watches) takes its packets as bodies of their own.
    let tail: Vec<super::Body> = v
        .out
        .split_off(from.min(v.out.len()))
        .into_iter()
        .flat_map(|b| b.unpack())
        .collect();
    let mut pending: Option<(i32, u128)> = None;
    let flush = |v: &mut Viewer, pending: &mut Option<(i32, u128)>| {
        if let Some((id, uuid)) = pending.take() {
            let values = v.tracker.watches[&uuid].clone();
            let packet = play::Clientbound::SetEntityData(SetEntityData { id, values });
            v.out.push(super::Body::from(packet.encode()));
        }
    };
    for body in tail {
        let mut r = Reader::new(&body);
        let Ok(packet_id) = r.varint() else {
            flush(v, &mut pending);
            v.out.push(body);
            continue;
        };
        let watched = |v: &Viewer, id: i32| {
            v.tracker
                .seen
                .get(&id)
                .map(|t| t.uuid)
                .filter(|u| v.tracker.watches.contains_key(u))
        };
        if packet_id == ids::SET_ENTITY_DATA {
            if let Ok(play::Clientbound::SetEntityData(mut data)) =
                play::Clientbound::decode(packet_id, &body[r.position()..])
                && let Some(uuid) = watched(v, data.id)
            {
                for kept in &v.tracker.watches[&uuid] {
                    match data.values.iter_mut().find(|m| m.0 == kept.0) {
                        Some(slot) => *slot = kept.clone(),
                        None => data.values.push(kept.clone()),
                    }
                }
                if pending.is_some_and(|p| p.0 == data.id) {
                    pending = None;
                }
                flush(v, &mut pending);
                v.out.push(super::Body::from(
                    play::Clientbound::SetEntityData(data).encode(),
                ));
                continue;
            }
        } else if packet_id == ids::ADD_ENTITY
            && let Ok(play::Clientbound::AddEntity(add)) =
                play::Clientbound::decode(packet_id, &body[r.position()..])
        {
            flush(v, &mut pending);
            let uuid = watched(v, add.id);
            v.out.push(body);
            pending = uuid.map(|u| (add.id, u));
            continue;
        }
        flush(v, &mut pending);
        v.out.push(body);
    }
    flush(v, &mut pending);
}

/// One entity's packets, encoded once for all the clients they go to.
#[derive(Default)]
struct Bodies {
    all: Vec<super::Body>,
    /// What vanilla clients get instead when the packets contain Horizon-only data.
    vanilla: Option<Vec<super::Body>>,
}

impl Bodies {
    fn encode(&mut self, packets: &[play::Clientbound]) {
        self.all.clear();
        self.all
            .extend(packets.iter().map(|p| super::Body::shared(p.encode())));
        self.vanilla = packets
            .iter()
            .any(
                |p| matches!(p, play::Clientbound::SetEntityData(data) if names_horizon_data(data)),
            )
            .then(|| {
                packets
                    .iter()
                    .zip(&self.all)
                    .filter_map(|(packet, body)| match packet {
                        play::Clientbound::SetEntityData(data) if names_horizon_data(data) => {
                            vanilla_metadata(data)
                        }
                        _ => Some(body.clone()),
                    })
                    .collect()
            });
    }

    fn of(packets: &[play::Clientbound]) -> Self {
        let mut bodies = Self::default();
        bodies.encode(packets);
        bodies
    }

    fn to(&self, viewer: &Viewer) -> &[super::Body] {
        match &self.vanilla {
            Some(vanilla) if !viewer.horizon => vanilla,
            _ => &self.all,
        }
    }
}

/// The exact head yaw of `heads` as one `horizon:head_rotation_sync` custom payload; None
/// when it cannot be written (a yaw that is not finite), never for its count.
fn head_sync_body(heads: Vec<Head>) -> Option<super::Body> {
    let data = head_rotation_sync::encode(&head_rotation_sync::Message { heads }).ok()?;
    Some(
        play::Clientbound::CustomPayload(CustomPayload {
            channel: head_rotation_sync::CHANNEL.into(),
            data,
        })
        .encode()
        .into(),
    )
}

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
                        let indexed = !alias.is_some()
                            && v.sources.is_none()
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
                            v.tracker.verified.retain(|&(cx, cz), _| {
                                ((cx - vx).abs() <= reach && (cz - vz).abs() <= reach)
                                    || !chunk_index.contains_key(&(cx, cz))
                            });
                        }
                        let mut visit =
                            |&(cx, cz): &(i32, i32), members: &[u32], stat: &cells::Stat| {
                                // The chunk's alias nearest the client.
                                let (ax, az) = alias.nearest_block(
                                    cx * 16 + 8,
                                    cz * 16 + 8,
                                    &[[v.position[0], v.position[2]]],
                                );
                                let (cx, cz) = (ax >> 4, az >> 4);
                                if v.sources.is_none()
                                    && ((cx - vx).abs() > reach || (cz - vz).abs() > reach)
                                {
                                    cells::drop_cell(v, (cx, cz));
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

    /// Whether this tick's send pass runs on several threads: with many clients and many
    /// entities to send (a crowd, each player tracked by every other).
    fn send_apart(&self, viewers: usize, active: usize) -> bool {
        #[cfg(test)]
        if let Some(apart) = self.send_apart_always {
            return apart;
        }
        viewers >= SEND_APART_VIEWERS && active >= SEND_APART_ENTITIES
    }

    /// The send pass of [`Self::tick`], one entity after the other: its changes made once and
    /// sent to every client tracking it, and the clients that start tracking it paired with it.
    fn send_in_order(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
    ) {
        let mut heads: Vec<Vec<Head>> = viewers.iter().map(|_| Vec::new()).collect();
        for &index in active {
            let e = entities[index];
            let s = self.states.at_mut(self.states.slot_of_index(index));
            self.packets.clear();
            // Paired as it joined, then its first changes go to everyone
            // tracking it, those just paired with it included. Arrows wait for the
            // next tick's send_changes so impact updates (e.g. IN_GROUND) arrive after
            // the client's first tick (#7461).
            let synced = s.added
                && e.kind != "minecraft:player"
                && !s.arrow
                && !Self::deferred_first(s, e)
                && self
                    .synced
                    .iter()
                    .any(|&(after, through)| e.id > after && e.id <= through);
            // The changes of a synced one follow its pairing, so that is from before them.
            let before = synced.then(|| s.last_sent());
            if !s.added || synced {
                // ChunkMap.tick: sendChanges for an entity that changed
                // section, needs sync or is in entity-ticking range. An idle
                // one's update clock stands still and its changes wait.
                let first = self.deferred_first.get(&e.id).unwrap_or(e);
                if e.idle && !self.is_moved[index] && !e.needs_sync {
                    s.send_leash(e, &mut self.packets);
                } else {
                    s.send_changes(first, riding, &mut self.packets);
                }
            }
            s.added = false;
            // Nothing to send: no changes, and nobody starts tracking it.
            if self.packets.is_empty() && !self.pairs[index] {
                continue;
            }
            // The exact head yaw the byte-sized updates carry this tick, for a client
            // that negotiated the channel.
            let head = self.packets.iter().find_map(|p| match p {
                play::Clientbound::RotateHead(h) if h.id == e.id => Some(e.head_yaw),
                _ => None,
            });
            let mut encoded = false;
            let mut pairing: Option<Option<Bodies>> = None;
            let pairing_state = if s.general {
                e
            } else {
                self.joined.get(&e.id).unwrap_or(e)
            };
            for (viewer_index, (v, flags)) in viewers.iter_mut().zip(&self.flags).enumerate() {
                let f = flags[index];
                if f & TRACKS != 0 {
                    if self.packets.is_empty() {
                        continue;
                    }
                    if !encoded {
                        self.bodies.encode(&self.packets);
                        encoded = true;
                    }
                    v.out.extend(self.bodies.to(v).iter().cloned());
                    if v.head_sync
                        && let Some(yaw) = head
                    {
                        heads[viewer_index].push(Head { id: e.id, yaw });
                    }
                } else if f & SEES != 0
                    && !e.bare
                    && let Some(bodies) = pairing.get_or_insert_with(|| {
                        let at = before.unwrap_or_else(|| s.last_sent());
                        s.pairing_bodies(pairing_state, at, riding, &mut Vec::new())
                    })
                {
                    v.out.extend(bodies.to(v).iter().cloned());
                    if synced && !self.packets.is_empty() {
                        if !encoded {
                            self.bodies.encode(&self.packets);
                            encoded = true;
                        }
                        v.out.extend(self.bodies.to(v).iter().cloned());
                    }
                    if v.head_sync {
                        heads[viewer_index].push(Head {
                            id: e.id,
                            yaw: e.head_yaw,
                        });
                    }
                    if v.tracker
                        .seen
                        .insert(e.id, Arc::clone(&s.tracked))
                        .is_none()
                    {
                        v.tracker.events.push(TrackEvent {
                            start: true,
                            entity: e.id,
                            tracked: Arc::clone(&s.tracked),
                        });
                    }
                }
            }
        }
        // One custom payload per client a tick, splitting only past MAX_HEADS: the
        // same bytes as the parallel pass (`runs.rs`).
        for (v, heads) in viewers.iter_mut().zip(heads) {
            for chunk in heads.chunks(horizon_protocol::head_rotation_sync::MAX_HEADS) {
                v.out.extend(head_sync_body(chunk.to_vec()));
            }
        }
    }
}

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

    #[test]
    fn encode_rounds_ties_toward_positive_infinity() {
        assert_eq!(encode(-2.5 / 4096.0), -2);
        assert_eq!(encode(2.5 / 4096.0), 3);
    }

    fn state(x: f64) -> EntityState {
        EntityState {
            id: 7,
            uuid: 1,
            kind: "minecraft:zombie".into(),
            position: [x, 64.0, 0.0],
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            on_ground: true,
            velocity: [0.0; 3],
            acceleration_power: None,
            minecart_steps: None,
            data: 0,
            meta: Vec::new(),
            forced_meta: [0; 4],
            defaults: Vec::new(),
            equipment: Vec::new(),
            attributes: Vec::new(),
            precise: false,
            vertical_collision: false,
            horizontal_collision: false,
            needs_sync: false,
            sync_position: false,
            stepped: false,
            idle: false,
            bare: false,
            leash: None,
            spectator: false,
            watching: false,
            hidden: None,
            tracking_range: None,
            general: false,
        }
    }

    /// The send pass on several threads gives every client the bytes and tracking events of the
    /// pass in order: a crowd of players with mobs, arrows and items walking, crossing sections,
    /// joining (some synced as they join), leaving, idling, going bare and changing their data.
    #[test]
    #[ignore = "daily"]
    fn send_on_threads_matches_send_in_order() {
        let mut seed = 0x853c_49e6_748f_ea9b_u64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let kinds = [
            "minecraft:zombie",
            "minecraft:sheep",
            "minecraft:arrow",
            "minecraft:item",
        ];
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
            (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))).collect();
        let mut compared = 0;
        for level in 0..12 {
            let mut both = [Entities::default(), Entities::default()];
            both[0].send_apart_always = Some(false);
            both[1].send_apart_always = Some(true);
            let players = 2 + next(40) as i32;
            let mut trackers: [Vec<Tracker>; 2] =
                std::array::from_fn(|_| (0..players).map(|_| Tracker::default()).collect());
            let mut outs: [Vec<Vec<crate::lan::Body>>; 2] =
                std::array::from_fn(|_| vec![Vec::new(); players as usize]);
            let mut all: Vec<EntityState> = (0..players + 30 + next(200) as i32)
                .map(|i| {
                    let mut e = state((next(1000) as f64 / 1000.0 - 0.5) * 120.0);
                    e.id = 1 + i;
                    e.uuid = 1 + i as u128;
                    e.position[2] = (next(1000) as f64 / 1000.0 - 0.5) * 120.0;
                    if i >= players {
                        e.kind = kinds[next(4) as usize].into();
                    } else {
                        e.kind = "minecraft:player".into();
                    }
                    e
                })
                .collect();
            let mut next_id = all.len() as i32 + 1;
            for tick in 0..25 {
                let mut synced = Vec::new();
                if next(3) == 0 {
                    let mut e = state((next(1000) as f64 / 1000.0 - 0.5) * 60.0);
                    (e.id, e.uuid) = (next_id, next_id as u128);
                    e.kind = kinds[next(4) as usize].into();
                    synced.push((next_id - 1, next_id));
                    next_id += 1;
                    all.push(e);
                }
                if next(3) == 0 && all.len() > players as usize + 1 {
                    let at =
                        players as usize + next((all.len() - players as usize) as u64) as usize;
                    all.remove(at);
                }
                for e in &mut all {
                    if next(3) != 0 {
                        e.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * 3.0;
                        e.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * 3.0;
                        e.yaw = next(360) as f32;
                        e.head_yaw = next(360) as f32;
                    }
                    e.on_ground = next(4) != 0;
                    e.idle = e.kind != "minecraft:player" && next(5) == 0;
                    e.needs_sync = next(10) == 0;
                    e.bare = e.idle && next(2) == 0;
                    if next(6) == 0 {
                        e.meta = vec![(0, serializer::BYTE, Value::Byte(next(4) as i8))];
                    }
                    e.velocity = [next(3) as f64 * 0.1, 0.0, 0.0];
                }
                let refs: Vec<&EntityState> = all.iter().collect();
                let moved: Vec<bool> = (0..players).map(|_| tick == 0 || next(2) == 0).collect();
                for side in 0..2 {
                    let level_side = &mut both[side];
                    level_side.synced.clone_from(&synced);
                    for out in &mut outs[side] {
                        out.clear();
                    }
                    let mut viewers: Vec<Viewer> = trackers[side]
                        .iter_mut()
                        .zip(outs[side].iter_mut())
                        .enumerate()
                        .map(|(k, (tracker, out))| Viewer {
                            entity_id: 1 + k as i32,
                            horizon: true,
                            head_sync: false,
                            general_entity: false,
                            sources: None,
                            spectator: false,
                            permission: 0,
                            moved: moved[k],
                            position: all[k].position,
                            view_distance: 2 + (k as i32 % 4),
                            chunks: &chunks,
                            tracker,
                            out,
                            gone: None,
                        })
                        .collect();
                    level_side.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
                }
                let events = |trackers: &mut Vec<Tracker>| -> Vec<Vec<(bool, i32)>> {
                    trackers
                        .iter_mut()
                        .map(|t| {
                            t.take_events()
                                .iter()
                                .map(|e| (e.start, e.entity))
                                .collect()
                        })
                        .collect()
                };
                let [first, second] = &mut trackers;
                assert_eq!(events(first), events(second), "level {level}, tick {tick}");
                assert_eq!(outs[0], outs[1], "level {level}, tick {tick}");
                compared += outs[0].iter().map(Vec::len).sum::<usize>();
            }
        }
        assert!(
            compared > 20_000,
            "the clients were sent their entities ({compared})"
        );
    }

    #[test]
    fn states_are_written_over_last_ticks_in_place() {
        let mut states = States::default();
        let e = states.add(1, 1, "minecraft:zombie");
        e.position = [1.0, 2.0, 3.0];
        e.meta.push((9, serializer::FLOAT, Value::Float(20.0)));
        e.equipment.push((0, None));
        let (kind, meta) = (e.kind.as_ptr(), e.meta.as_ptr());
        states.push(state(2.0));
        states.clear();
        let e = states.add(3, 3, "minecraft:husk");
        // Nothing of the last tick's state is left, but its allocations are.
        let fresh = EntityState {
            id: 3,
            uuid: 3,
            kind: "minecraft:husk".into(),
            ..EntityState::default()
        };
        assert_eq!(*e, fresh);
        assert_eq!((e.kind.as_ptr(), e.meta.as_ptr()), (kind, meta));
        assert_eq!(states.as_slice(), std::slice::from_ref(&fresh));
        states.extend([state(5.0), state(6.0)]);
        assert_eq!(states.as_slice(), [fresh, state(5.0), state(6.0)]);
    }

    /// The room a crowd took is given back once it has been gone a while, and the entities
    /// that stayed are sent what they would have been sent had there been no crowd worth
    /// giving back.
    #[test]
    fn a_crowds_room_goes_without_changing_what_the_rest_are_sent() {
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        // One crowd past the room kept, one within it, so only the first is given back.
        let run = |crowd: i32| {
            let mut level = Entities::default();
            let mut states = States::default();
            let mut tracker = Tracker::default();
            let mut sent = Vec::new();
            for tick in 0..ROOM_WAIT as i32 + 20 {
                states.clear();
                let ids = (1..=3).chain(10..10 + if tick == 0 { crowd } else { 0 });
                states.extend(ids.map(|id| {
                    let x = if id < 10 {
                        f64::from(tick % 7) + 0.5
                    } else {
                        8.0
                    };
                    let mut e = state(x);
                    (e.id, e.uuid) = (id, id as u128);
                    e
                }));
                let refs: Vec<&EntityState> = states.as_slice().iter().collect();
                let mut out = Vec::new();
                let mut viewers = [Viewer {
                    entity_id: 1_000_000,
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    sources: None,
                    spectator: false,
                    permission: 0,
                    moved: tick == 0,
                    position: [0.0, 64.0, 0.0],
                    view_distance: 4,
                    chunks: &chunks,
                    tracker: &mut tracker,
                    out: &mut out,
                    gone: None,
                }];
                level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
                // The first two ticks hold the crowd's own spawns and removals.
                if tick > 1 {
                    sent.push(out);
                }
            }
            (sent, level.states.room(), states.list.len())
        };
        let (after_crowd, room, listed) = run(KEPT_ROOM as i32 + 100);
        let (after_few, few_room, _) = run(100);
        assert_eq!(after_crowd, after_few);
        assert!(after_crowd.iter().any(|out| !out.is_empty()));
        assert_eq!((room, listed), (3, 3));
        assert_eq!(few_room, 103);
    }

    #[test]
    fn room_goes_only_after_an_unbroken_quiet_wait() {
        let mut slack = Slack::default();
        let room = KEPT_ROOM * 4;
        for _ in 1..ROOM_WAIT {
            assert!(!slack.due(3, room));
        }
        // One busy pass in place of the last quiet one starts the wait again.
        assert!(!slack.due(room / 2, room));
        for _ in 1..ROOM_WAIT {
            assert!(!slack.due(3, room));
        }
        assert!(slack.due(3, room));
    }

    #[test]
    fn states_past_this_ticks_go_when_room_is_given_back() {
        let mut states = States::default();
        states.extend((0..100).map(|n| state(f64::from(n))));
        states.clear();
        states.extend([state(5.0), state(6.0)]);
        states.shrink_to_fit();
        assert_eq!(states.as_slice(), [state(5.0), state(6.0)]);
        assert_eq!((states.list.len(), states.resolved.len()), (2, 2));
        assert!(states.list.capacity() < 100);
        states.push(state(7.0));
        assert_eq!(states.as_slice(), [state(5.0), state(6.0), state(7.0)]);
    }

    /// The guest reset keeps equipment and attribute entries for an in-place rewrite.
    /// The ordinary `States::add` clears them while keeping their allocations.
    #[test]
    fn reusing_reset_keeps_equipment_and_attributes_for_the_next_guest() {
        let mut states = States::default();
        let e = states.add(1, 1, "minecraft:player");
        e.equipment.push((0, None));
        e.attributes.push(AttributeSnapshot {
            attribute: 1,
            base: 20.0,
            modifiers: Vec::new(),
        });
        e.meta.push((9, serializer::FLOAT, Value::Float(20.0)));
        let (equipment, attributes) = (e.equipment.as_ptr(), e.attributes.as_ptr());
        e.reset_reusing_equipment_and_attributes(2, 7, "minecraft:player");
        assert_eq!((e.id, e.uuid, e.kind.as_str()), (2, 7, "minecraft:player"));
        assert_eq!(
            e.equipment,
            [(0, None)],
            "the entries the next fill rewrites in place"
        );
        assert_eq!(e.attributes.len(), 1);
        assert_eq!(e.attributes[0].attribute, 1);
        assert!(e.meta.is_empty(), "meta is still reset");
        assert_eq!(
            (e.equipment.as_ptr(), e.attributes.as_ptr()),
            (equipment, attributes),
            "their allocations are kept"
        );
        states.clear();
        let e = states.add(3, 3, "minecraft:zombie");
        assert!(
            e.equipment.is_empty() && e.attributes.is_empty(),
            "the plain reset clears them"
        );
        assert_eq!(
            e.equipment.as_ptr(),
            equipment,
            "clearing keeps the allocation"
        );
    }

    #[test]
    fn resolve_uuids_reuses_a_slots_uuid_for_the_same_entity_id() {
        let mut states = States::default();
        let mut resolved = Vec::new();
        let mut resolve = |id: u32| {
            resolved.push(id);
            100 + u128::from(id)
        };
        for _ in 0..2 {
            states.clear();
            states.add(7, 0, "minecraft:zombie");
            states.add(9, 0, "minecraft:cow");
            states.resolve_uuids(&mut resolve);
            assert_eq!(states.as_slice()[0].uuid, 107);
            assert_eq!(states.as_slice()[1].uuid, 109);
        }
        // Same ids in the same slots resolve once; a new id in a slot resolves
        // again, a pushed state resolves even with its slot's id, and a bare
        // state is never resolved (its UUID is never read).
        states.clear();
        states.add(8, 0, "minecraft:pig");
        states.resolve_uuids(&mut resolve);
        assert_eq!(states.as_slice()[0].uuid, 108);
        states.clear();
        let mut pushed = state(0.0);
        pushed.id = 8;
        pushed.uuid = 0;
        states.push(pushed);
        states.resolve_uuids(&mut resolve);
        assert_eq!(states.as_slice()[0].uuid, 108);
        states.clear();
        states.add(10, 0, "minecraft:zombie").bare = true;
        states.resolve_uuids(&mut resolve);
        assert_eq!(states.as_slice()[0].uuid, 0);
        // `i32::MIN` is a valid entity id (u32 2^31), not an empty cache slot.
        states.clear();
        states.add(i32::MIN, 0, "minecraft:zombie");
        states.resolve_uuids(&mut resolve);
        assert_eq!(states.as_slice()[0].uuid, 100 + u128::from(1u32 << 31));
        drop(resolve);
        assert_eq!(resolved, [7, 9, 8, 8, 1 << 31]);
    }

    /// The entity as added this tick, then its updates (one a tick).
    fn added(e: &EntityState) -> ServerEntity {
        ServerEntity::new(e, Some(100), &Riding::default())
    }
    fn changes(s: &mut ServerEntity, e: &EntityState) -> Vec<play::Clientbound> {
        let mut out = Vec::new();
        s.send_changes(e, &Riding::default(), &mut out);
        out
    }

    /// The exact head yaw goes where the byte-sized `RotateHead` goes, but only to a
    /// client that negotiated the channel.
    #[test]
    fn exact_head_yaw_goes_only_to_a_client_that_negotiated_it() {
        use horizon_protocol::buf::Reader;
        let chunks = [(0, 0)].into_iter().collect();
        let mut all = vec![state(0.0)];
        let mut trackers = [Tracker::default(), Tracker::default()];
        let mut outs: [Vec<crate::lan::Body>; 2] = [Vec::new(), Vec::new()];
        let mut level = Entities::default();
        let mut viewers: Vec<Viewer> = trackers
            .iter_mut()
            .zip(outs.iter_mut())
            .enumerate()
            .map(|(k, (tracker, out))| Viewer {
                entity_id: 100 + k as i32,
                spectator: false,
                permission: 0,
                horizon: true,
                head_sync: k == 0,
                general_entity: false,
                moved: true,
                position: [0.0; 3],
                view_distance: 10,
                chunks: &chunks,
                sources: None,
                tracker,
                out,
                gone: None,
            })
            .collect();
        let tick =
            |all: &mut Vec<EntityState>, level: &mut Entities, viewers: &mut [Viewer<'_>]| {
                let refs: Vec<&EntityState> = all.iter().collect();
                level.tick(&refs, &Riding::default(), viewers, |_| Some(100));
            };
        // The first tick pairs both clients with the zombie.
        tick(&mut all, &mut level, &mut viewers);
        // A head turn no byte carries, sent at once rather than at its update interval.
        all[0].head_yaw = 12.34;
        all[0].needs_sync = true;
        tick(&mut all, &mut level, &mut viewers);
        drop(viewers);
        let heads = |out: &[crate::lan::Body]| -> Vec<f32> {
            let mut yaws = Vec::new();
            for packet in out.iter().flat_map(crate::lan::Body::packets) {
                let mut r = Reader::new(packet);
                let Ok(id) = r.varint() else { continue };
                if let Ok(play::Clientbound::CustomPayload(p)) =
                    play::Clientbound::decode(id, r.rest())
                    && p.channel == head_rotation_sync::CHANNEL
                {
                    yaws.extend(
                        head_rotation_sync::decode(&p.data)
                            .unwrap()
                            .heads
                            .iter()
                            .map(|h| h.yaw),
                    );
                }
            }
            yaws
        };
        // The pairing's exact yaw, then the turn; none for the client without the channel.
        assert_eq!(heads(&outs[0]), vec![0.0, 12.34]);
        assert!(heads(&outs[1]).is_empty());
        // Both got the vanilla byte-sized rotation.
        let rotates = |out: &[crate::lan::Body]| {
            out.iter()
                .flat_map(crate::lan::Body::packets)
                .any(|packet| {
                    let mut r = Reader::new(packet);
                    let Ok(id) = r.varint() else { return false };
                    matches!(
                        play::Clientbound::decode(id, r.rest()),
                        Ok(play::Clientbound::RotateHead(_))
                    )
                })
        };
        assert!(rotates(&outs[0]) && rotates(&outs[1]));
    }

    #[test]
    fn forced_default_is_sent_on_each_write_but_equal_unforced_is_not() {
        let mut display = state(0.0);
        display.kind = "minecraft:block_display".into();
        display.defaults.push((8, serializer::INT, Value::Int(0)));
        let mut tracker = added(&display);
        for _ in 0..2 {
            display.forced_meta[0] = 1 << 8;
            let packets = changes(&mut tracker, &display);
            assert_eq!(packets.iter().filter(|p| matches!(p,
                play::Clientbound::SetEntityData(data) if data.values == [(8, serializer::INT, Value::Int(0))]
            )).count(), 1);
            display.forced_meta = [0; 4];
            assert!(
                !changes(&mut tracker, &display)
                    .iter()
                    .any(|p| matches!(p, play::Clientbound::SetEntityData(_)))
            );
        }
    }

    #[test]
    fn a_falling_block_sends_gravity_restored_between_position_updates() {
        let mut sand = state(0.0);
        sand.kind = "minecraft:falling_block".into();
        sand.on_ground = false;
        sand.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
        let mut tracker = added(&sand);
        // Tick zero is a position update. The flag changes on the next tick.
        changes(&mut tracker, &sand);
        sand.meta.clear();
        let packets = changes(&mut tracker, &sand);
        assert!(packets.iter().any(|packet| matches!(packet,
            play::Clientbound::SetEntityData(data)
                if data.values == [(5, serializer::BOOLEAN, Value::Bool(false))]
        )));
    }

    #[test]
    fn furnace_cart_sends_unpowered_metadata_when_fuel_runs_out() {
        let mut cart = state(0.0);
        cart.kind = "minecraft:furnace_minecart".into();
        cart.defaults
            .push((13, serializer::BOOLEAN, Value::Bool(false)));
        cart.meta.push((13, serializer::BOOLEAN, Value::Bool(true)));
        let mut tracker = added(&cart);
        cart.meta.clear();
        let mut packets = Vec::new();
        tracker.send_dirty(&cart, true, &mut packets);
        assert!(packets.iter().any(|packet| matches!(packet,
            play::Clientbound::SetEntityData(data)
                if data.values.contains(&(13, serializer::BOOLEAN, Value::Bool(false)))
        )));
    }

    #[test]
    fn moves_go_out_every_update_interval() {
        let mut s = added(&state(0.0));
        let mut spawn = Vec::new();
        s.pairing(
            &state(0.0),
            s.last_sent(),
            100,
            &Riding::default(),
            &mut spawn,
        );
        assert!(matches!(spawn[..], [play::Clientbound::AddEntity(_)]));
        // Tick 0 is due and a multiple of 60: the position goes out unchanged.
        assert!(matches!(
            changes(&mut s, &state(0.0))[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
        // A zombie updates every third tick.
        assert!(changes(&mut s, &state(0.5)).is_empty());
        assert!(changes(&mut s, &state(0.5)).is_empty());
        assert!(matches!(
            changes(&mut s, &state(0.5))[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
        for _ in 0..2 {
            changes(&mut s, &state(40.0));
        }
        let jump = changes(&mut s, &state(40.0));
        assert!(matches!(jump[0], play::Clientbound::EntityPositionSync(_)));
    }

    #[test]
    fn a_knocked_back_mob_is_sent_at_once() {
        let mut s = added(&state(0.0));
        changes(&mut s, &state(0.0));
        // Not due (tick 1 of 3), but LivingEntity.knockback set needsSync:
        // its move and its new motion go out now.
        let mut knocked = state(0.3);
        knocked.velocity = [0.2, 0.3, 0.0];
        knocked.needs_sync = true;
        let out = changes(&mut s, &knocked);
        assert!(
            matches!(
                out[..],
                [
                    play::Clientbound::SetEntityMotion(_),
                    play::Clientbound::MoveEntityPos(_)
                ]
            ),
            "{out:?}"
        );
        // Then every third tick again.
        assert!(changes(&mut s, &state(0.5)).is_empty());
        assert!(matches!(
            changes(&mut s, &state(0.6))[..],
            [
                play::Clientbound::SetEntityMotion(_),
                play::Clientbound::MoveEntityPos(_)
            ]
        ));
    }

    /// ServerEntity.sendChanges sends the motion of an entity that doesn't
    /// track deltas (a player) while it glides: `entity.needsSync ||
    /// trackDelta || entity instanceof LivingEntity l && l.isFallFlying()`,
    /// on its update ticks (every 2nd for a player), when it moved away from
    /// lastSentMovement by more than 1.0E-7 squared.
    #[test]
    fn a_gliding_player_sends_its_motion() {
        let motion = |out: &[play::Clientbound]| -> Vec<[f64; 3]> {
            out.iter()
                .filter_map(|p| match p {
                    play::Clientbound::SetEntityMotion(m) if m.id == 7 => Some(m.velocity),
                    _ => None,
                })
                .collect()
        };
        let mut e = state(0.0);
        e.kind = "minecraft:player".into();
        e.on_ground = false;
        let mut s = added(&e);
        // Falling without the elytra open: no motion, due or not.
        e.velocity = [0.5, -0.1, 0.0];
        assert!(motion(&changes(&mut s, &e)).is_empty());
        assert!(motion(&changes(&mut s, &e)).is_empty());
        // Gliding (DATA_SHARED_FLAGS_ID bit 7): tick 2 is due.
        e.meta = vec![(0, serializer::BYTE, Value::Byte(-0x80))];
        assert_eq!(motion(&changes(&mut s, &e)), [[0.5, -0.1, 0.0]]);
        // Tick 3 isn't due; tick 4 sends the new motion.
        e.velocity = [0.6, -0.05, 0.1];
        assert!(motion(&changes(&mut s, &e)).is_empty());
        assert_eq!(motion(&changes(&mut s, &e)), [[0.6, -0.05, 0.1]]);
        // Unchanged: nothing on tick 6.
        changes(&mut s, &e);
        assert!(motion(&changes(&mut s, &e)).is_empty());
    }

    /// `ServerEntity.getRequiresPrecisePosition` is false for an item, so a
    /// drop whose data has to be sent again still moves by a delta; only the
    /// collision case takes the exact-position packet.
    #[test]
    fn an_item_that_needs_its_data_sent_again_still_moves_by_a_delta() {
        let mut e = state(0.0);
        e.kind = "minecraft:item".into();
        e.position = [0.3, 64.0, 0.3];
        let mut s = added(&e);
        e.needs_sync = true;
        e.position = [0.7, 64.0, 0.3];
        assert!(matches!(
            changes(&mut s, &e)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
    }

    #[test]
    fn fireballs_bundle_their_motion_with_their_power() {
        let mut e = state(0.0);
        e.kind = "minecraft:fireball".into();
        e.on_ground = false;
        let mut s = added(&e);
        e.velocity = [0.0, 0.0, 0.5];
        let out = changes(&mut s, &e);
        assert!(matches!(
            out[..],
            [
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::SetEntityMotion(_),
                play::Clientbound::ProjectilePower(play::ProjectilePower { power, .. }),
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::MoveEntityPos(_),
            ] if power == 0.1
        ));
    }

    #[test]
    fn a_deflected_fireballs_bundle_carries_its_halved_power() {
        // ServerEntity.sendChanges bundles the velocity with
        // `projectile.accelerationPower`. A breeze's deflection halves it and
        // sets needsSync, so the guest is told 0.05 in the same tick it turns.
        let mut e = state(0.0);
        e.kind = "minecraft:fireball".into();
        e.on_ground = false;
        e.acceleration_power = Some(0.1);
        let mut s = added(&e);
        e.acceleration_power = Some(0.05);
        e.velocity = [0.0, 0.0, -0.05];
        e.needs_sync = true;
        let out = changes(&mut s, &e);
        assert!(
            matches!(
                out[..],
                [
                    play::Clientbound::BundleDelimiter(_),
                    play::Clientbound::SetEntityMotion(_),
                    play::Clientbound::ProjectilePower(play::ProjectilePower { power, .. }),
                    play::Clientbound::BundleDelimiter(_),
                    play::Clientbound::MoveEntityPos(_),
                ] if power == 0.05
            ),
            "{out:?}"
        );
    }

    #[test]
    fn arrows_send_position_and_rotation_every_update() {
        let mut e = state(0.0);
        e.kind = "minecraft:arrow".into();
        let mut s = added(&e);
        assert!(matches!(
            changes(&mut s, &e)[..],
            [play::Clientbound::MoveEntityPosRot(_)]
        ));
    }

    /// `ServerEntity.isFullPrecisionEncodingRequired`: an item that came to
    /// rest against a block gets its exact position, because a delta decodes
    /// to the 1/4096 grid. Vanilla's axis pairs cross over, and another kind
    /// of entity that collided is not an item.
    #[test]
    fn an_item_stopped_by_a_block_needs_full_precision() {
        let mut item = state(0.0);
        item.kind = "minecraft:item".into();
        item.position = [0.3, 64.0, 0.3];
        assert!(!full_precision_required(&item, [1, 0, 0]));
        item.vertical_collision = true;
        assert!(full_precision_required(&item, [1, 0, 0]));
        item.vertical_collision = false;
        item.horizontal_collision = true;
        // A horizontal stop pairs an x delta with z, exactly as vanilla does.
        assert!(full_precision_required(&item, [1, 0, 0]));
        item.position[2] = 0.5;
        assert!(!full_precision_required(&item, [1, 0, 0]));
        // A drop that only moved in y says nothing about x and z.
        item.position[2] = 0.3;
        assert!(!full_precision_required(&item, [0, 9, 0]));
        item.kind = "minecraft:zombie".into();
        assert!(!full_precision_required(&item, [1, 0, 0]));
    }

    /// The same through `send_changes`: a slow item stopped by a wall would
    /// have its resting point rounded to the delta grid, so at its next update
    /// (an item's is every 20 ticks) it goes out as a position sync carrying
    /// the exact point; one that hit nothing keeps the quantised delta.
    #[test]
    fn a_slow_item_stopped_by_a_wall_syncs_its_exact_position() {
        let stop = |collision: bool| {
            let mut e = state(0.0);
            e.kind = "minecraft:item".into();
            let mut s = added(&e);
            changes(&mut s, &e);
            e.position = [0.3, 64.0, 0.3];
            e.horizontal_collision = collision;
            for _ in 0..19 {
                assert!(changes(&mut s, &e).is_empty());
            }
            changes(&mut s, &e)
        };
        let out = stop(true);
        assert!(
            matches!(&out[..], [play::Clientbound::EntityPositionSync(p)]
                if p.path.end() == [0.3, 64.0, 0.3]),
            "{out:?}"
        );
        let out = stop(false);
        assert!(matches!(&out[..], [play::Clientbound::MoveEntityPos(_)]));
    }

    #[test]
    fn precise_entities_sync_their_position() {
        let mut e = state(0.0);
        e.kind = "minecraft:tnt".into();
        e.precise = true;
        let mut s = added(&e);
        assert!(matches!(
            changes(&mut s, &e)[..],
            [play::Clientbound::EntityPositionSync(_)]
        ));
    }

    #[test]
    fn landing_sends_a_position_sync() {
        let mut e = state(0.0);
        let mut s = added(&e);
        changes(&mut s, &e);
        e.on_ground = false;
        changes(&mut s, &e);
        changes(&mut s, &e);
        assert!(matches!(
            changes(&mut s, &e)[..],
            [play::Clientbound::EntityPositionSync(_)]
        ));
    }

    #[test]
    fn attributes_pair_whole_then_send_the_changed_instances_when_due() {
        let speed = |base| AttributeSnapshot {
            attribute: 26,
            base,
            modifiers: Vec::new(),
        };
        let armor = AttributeSnapshot {
            attribute: 1,
            base: 0.0,
            modifiers: Vec::new(),
        };
        let mut e = state(0.0);
        e.attributes = vec![speed(0.23), armor];
        let mut s = added(&e);
        let mut spawn = Vec::new();
        s.pairing(&e, s.last_sent(), 100, &Riding::default(), &mut spawn);
        let Some(play::Clientbound::UpdateAttributes(p)) = spawn.get(1) else {
            panic!("expected the attributes after the add");
        };
        assert_eq!(p.values, e.attributes);
        changes(&mut s, &e);
        e.attributes[0] = speed(0.3);
        // Not due (a zombie's interval is 3): sendDirtyEntityData waits for the update.
        assert!(changes(&mut s, &e).is_empty());
        assert!(changes(&mut s, &e).is_empty());
        let out = changes(&mut s, &e);
        let Some(play::Clientbound::UpdateAttributes(p)) = out
            .iter()
            .find(|p| matches!(p, play::Clientbound::UpdateAttributes(_)))
        else {
            panic!("expected the changed attribute");
        };
        assert_eq!(p.values, vec![speed(0.3)]);
    }

    #[test]
    fn cleared_flags_and_pose_go_back_to_their_default() {
        let mut e = state(0.0);
        let mut s = added(&e);
        changes(&mut s, &e);
        // A crouching player: the crouch flag and the crouching pose.
        e.meta = vec![
            (0, serializer::BYTE, Value::Byte(2)),
            (6, serializer::POSE, Value::Id(5)),
        ];
        changes(&mut s, &e);
        e.meta.clear();
        let data = changes(&mut s, &e)
            .into_iter()
            .find_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d),
                _ => None,
            })
            .expect("standing up is sent");
        assert_eq!(
            data.values,
            vec![
                (0, serializer::BYTE, Value::Byte(0)),
                (6, serializer::POSE, Value::Id(0)),
            ]
        );
        assert!(changes(&mut s, &e).is_empty());
    }

    #[test]
    fn an_emptied_item_frame_sends_its_empty_item_and_rotation() {
        let mut e = state(0.0);
        e.kind = "minecraft:item_frame".into();
        let mut s = added(&e);
        changes(&mut s, &e);
        e.meta = vec![
            (
                9,
                serializer::ITEM_STACK,
                Value::Item(Some(Stack::new(5, 1))),
            ),
            (10, serializer::INT, Value::Int(3)),
        ];
        changes(&mut s, &e);
        // Punched out (ItemFrame.removeFramedMap, setItem(EMPTY)): both back to the default.
        e.meta.clear();
        let data = changes(&mut s, &e)
            .into_iter()
            .find_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d),
                _ => None,
            })
            .expect("the empty frame is sent");
        assert_eq!(
            data.values,
            vec![
                (9, serializer::ITEM_STACK, Value::Item(None)),
                (10, serializer::INT, Value::Int(0)),
            ]
        );
    }

    #[test]
    fn a_cleared_crystal_beam_is_sent() {
        let mut e = state(0.0);
        e.kind = "minecraft:end_crystal".into();
        e.defaults = vec![(8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None))];
        e.meta = vec![(
            8,
            serializer::OPTIONAL_BLOCK_POS,
            Value::OptPos(Some([0, 128, 0])),
        )];
        let mut s = added(&e);
        e.meta.clear();
        let mut packets = Vec::new();
        s.send_dirty(&e, true, &mut packets);
        let sent: Vec<_> = packets
            .iter()
            .filter_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d.values.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(
            sent,
            vec![(8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None))]
        );
    }

    /// `ServerEntity.handleMinecartPosRot`: the steps the server cart
    /// recorded this tick (drained into the state by `lan_entities`) go out
    /// as one `MoveMinecartAlongTrack` to every client tracking the cart —
    /// the integrated host window is a tracking client like any guest, so
    /// its rider camera plays the same curve a remote client's does.
    #[test]
    fn a_minecarts_recorded_steps_go_out_as_move_minecart_along_track() {
        let mut e = state(0.0);
        e.kind = "minecraft:minecart".into();
        let mut s = added(&e);
        let step = play::MinecartStep {
            position: [1.0, 64.0, 0.0],
            movement: [0.0; 3],
            yaw: 0,
            pitch: 0,
            weight: 1.0,
        };
        e.needs_sync = true;
        e.minecart_steps = Some(vec![step.clone(), step]);
        let out = changes(&mut s, &e);
        let sent = out.iter().find_map(|p| match p {
            play::Clientbound::MoveMinecartAlongTrack(m) => Some(m),
            _ => None,
        });
        let sent = sent.expect("the recorded steps are sent");
        assert_eq!(sent.id, 7);
        assert_eq!(sent.steps.len(), 2);
        assert_eq!(sent.steps[0].position, [1.0, 64.0, 0.0]);
        assert!(
            !out.iter().any(|p| matches!(
                p,
                play::Clientbound::MoveEntityPos(_)
                    | play::Clientbound::MoveEntityPosRot(_)
                    | play::Clientbound::EntityPositionSync(_)
            )),
            "a new-behavior cart moves by its steps alone: {out:?}"
        );
    }

    #[test]
    fn a_minecart_wobble_reset_to_zero_is_sent() {
        let mut e = state(0.0);
        e.kind = "minecraft:minecart".into();
        e.defaults = vec![
            (8, serializer::INT, Value::Int(0)),
            (9, serializer::INT, Value::Int(1)),
            (10, serializer::FLOAT, Value::Float(0.0)),
        ];
        e.meta = vec![
            (8, serializer::INT, Value::Int(7)),
            (10, serializer::FLOAT, Value::Float(12.5)),
        ];
        let mut s = added(&e);
        changes(&mut s, &e);
        e.meta.clear();
        let data = changes(&mut s, &e)
            .into_iter()
            .find_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d),
                _ => None,
            })
            .expect("the reset is sent");
        assert_eq!(
            data.values,
            vec![
                (8, serializer::INT, Value::Int(0)),
                (10, serializer::FLOAT, Value::Float(0.0)),
            ]
        );
    }

    #[test]
    fn a_dragon_back_at_its_defaults_is_sent() {
        let mut e = state(0.0);
        e.kind = "minecraft:ender_dragon".into();
        // `lan_dragon_state` lists these; the values leave `meta` at them.
        e.defaults = vec![
            (9, serializer::FLOAT, Value::Float(1.0)),
            (15, serializer::BYTE, Value::Byte(0)),
            (16, serializer::INT, Value::Int(10)),
        ];
        e.meta = vec![
            (9, serializer::FLOAT, Value::Float(150.0)),
            (15, serializer::BYTE, Value::Byte(4)),
            (16, serializer::INT, Value::Int(4)),
        ];
        let mut s = added(&e);
        changes(&mut s, &e);
        e.meta.clear();
        let sent: Vec<_> = changes(&mut s, &e)
            .into_iter()
            .filter_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d.values),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(
            sent,
            vec![
                (9, serializer::FLOAT, Value::Float(1.0)),
                (15, serializer::BYTE, Value::Byte(0)),
                (16, serializer::INT, Value::Int(10)),
            ]
        );
    }

    #[test]
    fn a_value_back_at_a_listed_default_is_sent() {
        let mut e = state(0.0);
        e.defaults = vec![(16, serializer::BOOLEAN, Value::Bool(false))];
        // A calf: paired with its baby flag, then grown up.
        e.meta = vec![(16, serializer::BOOLEAN, Value::Bool(true))];
        let mut s = added(&e);
        changes(&mut s, &e);
        e.meta.clear();
        let data = changes(&mut s, &e)
            .into_iter()
            .find_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d),
                _ => None,
            })
            .expect("growing up is sent");
        assert_eq!(
            data.values,
            vec![(16, serializer::BOOLEAN, Value::Bool(false))]
        );
        assert!(changes(&mut s, &e).is_empty());
    }

    #[test]
    fn metadata_and_equipment_send_only_the_changes() {
        let mut e = state(0.0);
        let mut s = added(&e);
        changes(&mut s, &e);
        e.meta.push((0, 0, Value::Byte(1)));
        e.equipment.push((0, Some(Stack::new(5, 1))));
        let out = changes(&mut s, &e);
        assert!(
            out.iter()
                .any(|p| matches!(p, play::Clientbound::SetEntityData(_)))
        );
        assert!(
            out.iter()
                .any(|p| matches!(p, play::Clientbound::SetEquipment(_)))
        );
        assert!(changes(&mut s, &e).is_empty());
        e.equipment.clear();
        let out = changes(&mut s, &e);
        let Some(play::Clientbound::SetEquipment(eq)) = out.first() else {
            panic!("expected equipment");
        };
        assert_eq!(eq.slots, vec![(0, None)]);
    }

    #[test]
    fn a_lead_tied_and_untied_reaches_the_clients() {
        let link = |out: &[play::Clientbound]| {
            out.iter().find_map(|p| match p {
                play::Clientbound::SetEntityLink(l) => Some((l.source, l.dest)),
                _ => None,
            })
        };
        let mut e = state(0.0);
        let mut s = added(&e);
        changes(&mut s, &e);
        e.leash = Some(7);
        assert_eq!(link(&changes(&mut s, &e)), Some((e.id, 7)));
        assert_eq!(link(&changes(&mut s, &e)), None);
        e.leash = None;
        assert_eq!(link(&changes(&mut s, &e)), Some((e.id, 0)));
    }

    /// Two clients at the origin; the chunks they hold.
    struct Clients {
        chunks: crate::fast_hash::FxHashSet<(i32, i32)>,
        trackers: [Tracker; 2],
        /// What the last tick sent each client, as it was sent.
        sent: [Vec<super::super::Body>; 2],
        /// Its bytes.
        out: [Vec<Vec<u8>>; 2],
        positions: [[f64; 3]; 2],
        moved: [bool; 2],
        spectators: [bool; 2],
        permissions: [u8; 2],
        /// The first client's entities gone, where they were last sent.
        gone: Vec<[f64; 3]>,
    }

    impl Clients {
        fn new() -> Self {
            Self {
                chunks: (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect(),
                trackers: Default::default(),
                sent: Default::default(),
                out: Default::default(),
                positions: [[0.0, 64.0, 0.0]; 2],
                moved: [false; 2],
                spectators: [false; 2],
                permissions: [0; 2],
                gone: Vec::new(),
            }
        }
        fn tick(&mut self, level: &mut Entities, entities: &[&EntityState]) {
            self.tick_repairing(level, entities, &[]);
        }
        /// A tick that first sends the entities `repair` names to their trackers again.
        fn tick_repairing(
            &mut self,
            level: &mut Entities,
            entities: &[&EntityState],
            repair: &[u128],
        ) {
            for sent in &mut self.sent {
                sent.clear();
            }
            let [t0, t1] = &mut self.trackers;
            let [o0, o1] = &mut self.sent;
            let mut viewers = [
                Viewer {
                    entity_id: 1,
                    spectator: self.spectators[0],
                    permission: self.permissions[0],
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    moved: self.moved[0],
                    position: self.positions[0],
                    view_distance: 10,
                    chunks: &self.chunks,
                    sources: None,
                    tracker: t0,
                    out: o0,
                    gone: Some(&mut self.gone),
                },
                Viewer {
                    entity_id: 2,
                    spectator: self.spectators[1],
                    permission: self.permissions[1],
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    moved: self.moved[1],
                    position: self.positions[1],
                    view_distance: 10,
                    chunks: &self.chunks,
                    sources: None,
                    tracker: t1,
                    out: o1,
                    gone: None,
                },
            ];
            if !repair.is_empty() {
                level.repair(repair, &mut viewers);
            }
            level.tick(entities, &Riding::default(), &mut viewers, |_| Some(100));
            for (out, sent) in self.out.iter_mut().zip(&self.sent) {
                *out = super::super::Body::flatten(sent);
            }
        }
    }

    fn body(p: play::Clientbound) -> Vec<u8> {
        p.encode()
    }

    /// ChunkMap checks a pair again only when one side moves: a zombie
    /// walking into range within its section isn't paired with a client
    /// standing still until the client moves, and one walking out stays
    /// tracked until it changes section.
    #[test]
    fn pairs_are_checked_again_when_a_side_moves() {
        let mut level = Entities::default();
        let mut clients = Clients::new();
        clients.positions[0] = [-108.0, 64.0, 0.0];
        let mut me = state(-108.0);
        (me.id, me.kind) = (1, "minecraft:player".into());
        // 128.5 blocks away: past a zombie's 8 chunks.
        let tracks = |clients: &Clients| clients.trackers[0].is_tracking(7);
        clients.tick(&mut level, &[&me, &state(20.5)]);
        assert!(!tracks(&clients));
        // 127.5 blocks away, in the same section: not checked again.
        clients.tick(&mut level, &[&me, &state(19.5)]);
        assert!(!tracks(&clients));
        // The client's move checks every pair of it.
        clients.moved[0] = true;
        clients.tick(&mut level, &[&me, &state(19.5)]);
        assert!(tracks(&clients));
        clients.moved[0] = false;
        clients.tick(&mut level, &[&me, &state(20.5)]);
        assert!(tracks(&clients));
        // Into the next section, out of range: no longer tracked.
        clients.tick(&mut level, &[&me, &state(40.0)]);
        assert!(!tracks(&clients));
        // The other client (at the origin, its entity not in the level)
        // checks every pair each tick.
        assert!(clients.trackers[1].is_tracking(7));
    }

    #[test]
    fn every_client_gets_the_same_changes_and_late_ones_are_paired() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        // The second client is out of range at first.
        c.positions[1] = [500.0, 64.0, 0.0];
        let mut e = state(0.0);
        c.tick(&mut level, &[&e]);
        assert!(c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
        assert!(c.out[1].is_empty());
        // Tick 0's forced position goes to the client tracking it.
        c.tick(&mut level, &[&e]);
        assert_eq!(c.out[0].len(), 1);
        // The second client comes in range: paired with the entity as it is,
        // then sent the same changes as the first.
        c.positions[1] = [0.0, 64.0, 0.0];
        e.position[0] = 1.0;
        c.tick(&mut level, &[&e]);
        assert!(c.trackers[1].is_tracking(7));
        assert!(c.out[0].is_empty());
        assert_eq!(c.out[1].len(), 1);
        c.tick(&mut level, &[&e]);
        e.position[0] = 2.0;
        c.tick(&mut level, &[&e]);
        assert!(!c.out[0].is_empty());
        assert_eq!(c.out[0], c.out[1]);
    }

    /// ServerEntity.sendPairingData introduces an entity where its other clients have it
    /// (getPositionBase, getLastSentYRot, getLastSentMovement), not where it is: a client
    /// that starts tracking it between two updates adds the next relative move to that, so
    /// introducing it where it is now would move it twice.
    #[test]
    fn a_client_pairing_between_updates_ends_where_the_others_do() {
        let decode = |bytes: &[u8]| {
            let mut r = horizon_protocol::buf::Reader::new(bytes);
            let id = r.varint().unwrap();
            play::Clientbound::decode(id, r.rest()).unwrap()
        };
        let mut level = Entities::default();
        let mut c = Clients::new();
        c.positions[1] = [500.0, 64.0, 0.0];
        let mut e = state(0.0);
        c.tick(&mut level, &[&e]);
        // Its first update; the next one is three ticks later.
        c.tick(&mut level, &[&e]);
        // It falls and turns, and the second client comes into range before that is sent.
        e.position[1] = 63.5625;
        (e.yaw, e.head_yaw) = (90.0, 90.0);
        e.velocity = [0.0, -0.5, 0.0];
        c.positions[1] = [0.0, 64.0, 0.0];
        c.tick(&mut level, &[&e]);
        assert!(c.out[0].is_empty());
        let play::Clientbound::AddEntity(add) = decode(&c.out[1][0]) else {
            panic!("expected the entity's introduction");
        };
        assert_eq!(add.position, [0.0, 64.0, 0.0]);
        assert_eq!((add.yaw, add.head_yaw), (0, 0));
        c.tick(&mut level, &[&e]);
        c.tick(&mut level, &[&e]);
        // The same relative move for both: down 0.4375 once (in 1/4096 blocks).
        assert_eq!(c.out[0], c.out[1]);
        let moves: Vec<_> = c.out[1]
            .iter()
            .filter_map(|b| match decode(b) {
                play::Clientbound::MoveEntityPosRot(MoveEntityPosRot(m)) => m.delta,
                _ => None,
            })
            .collect();
        assert_eq!(moves, [VecDelta::Linear([0, -1792, 0])]);
    }

    /// ChunkMap.tick runs sendChanges only for an entity in entity-ticking
    /// range, one that changed section or one that needs sync. An idle
    /// zombie sends nothing, not even the position every 60 ticks (its
    /// update clock stands still); a data change waits until it is back in
    /// range, and then goes out as vanilla sends it. A lead goes out at once
    /// (Leashable), needsSync and a section change send its changes now.
    #[test]
    fn an_idle_entity_sends_only_what_chunk_map_sends() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut e = state(15.5);
        c.tick(&mut level, &[&e]);
        assert!(c.trackers.iter().all(|t| t.is_tracking(7)));
        // Its first update: tick 0's position.
        c.tick(&mut level, &[&e]);
        assert_eq!(c.out[0].len(), 1);
        e.idle = true;
        for _ in 0..100 {
            c.tick(&mut level, &[&e]);
            assert!(c.out.iter().all(Vec::is_empty));
        }
        let health = |h: f32| {
            body(play::Clientbound::SetEntityData(SetEntityData {
                id: 7,
                values: vec![(9, serializer::FLOAT, Value::Float(h))],
            }))
        };
        e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
        c.tick(&mut level, &[&e]);
        assert!(c.out.iter().all(Vec::is_empty));
        // Back in range: the change alone (update tick 1 is not a position one).
        e.idle = false;
        c.tick(&mut level, &[&e]);
        assert_eq!(c.out, [vec![health(5.0)], vec![health(5.0)]]);
        e.idle = true;
        e.meta[0].2 = Value::Float(4.0);
        e.needs_sync = true;
        c.tick(&mut level, &[&e]);
        assert_eq!(c.out[0], [health(4.0)]);
        e.needs_sync = false;
        e.leash = Some(3);
        c.tick(&mut level, &[&e]);
        let link = body(play::Clientbound::SetEntityLink(SetEntityLink {
            source: 7,
            dest: 3,
        }));
        assert_eq!(c.out[0], [link]);
        // Into the next section: a move.
        e.position[0] = 16.5;
        c.tick(&mut level, &[&e]);
        let moved = MoveEntityPos(MoveEntity {
            id: 7,
            delta: Some(VecDelta::Linear([4096, 0, 0])),
            rotation: None,
            on_ground: true,
        });
        assert_eq!(c.out[0], [body(play::Clientbound::MoveEntityPos(moved))]);
        c.tick(&mut level, &[&e]);
        assert!(c.out.iter().all(Vec::is_empty));
    }

    /// The clients pairing with an entity in the same pass, then tracking its changes, are
    /// each sent the bodies vanilla encodes for them, in order, and share one copy of each.
    #[test]
    fn clients_share_the_bytes_of_what_they_are_both_sent() {
        let shared = |c: &Clients| {
            assert_eq!(c.sent[0].len(), c.sent[1].len());
            // One copy: the same allocation (a body for a packet), or ranges of the same
            // chunk, the same packets of it (`Body::Run`).
            c.sent[0].iter().zip(&c.sent[1]).all(|pair| match pair {
                (super::super::Body::Shared(a), super::super::Body::Shared(b)) => Arc::ptr_eq(a, b),
                (super::super::Body::Run(a), super::super::Body::Run(b)) => {
                    let ((x, from, to), (y, from2, to2)) = (a.parts(), b.parts());
                    Arc::ptr_eq(x, y) && (from, to) == (from2, to2)
                }
                _ => false,
            })
        };
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut e = state(15.5);
        // Paired in the same pass: the bodies of ServerEntity.sendPairingData.
        c.tick(&mut level, &[&e]);
        let mut pairing = Vec::new();
        let paired = added(&e);
        paired.pairing(
            &e,
            paired.last_sent(),
            100,
            &Riding::default(),
            &mut pairing,
        );
        let pairing: Vec<_> = pairing.into_iter().map(body).collect();
        assert!(!pairing.is_empty());
        assert_eq!(c.out, [pairing.clone(), pairing]);
        assert!(shared(&c));
        // Its first update (tick 0's position), then a data change, to both.
        c.tick(&mut level, &[&e]);
        assert_eq!(c.out[0].len(), 1);
        assert!(shared(&c));
        e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
        c.tick(&mut level, &[&e]);
        let health = body(play::Clientbound::SetEntityData(SetEntityData {
            id: 7,
            values: vec![(9, serializer::FLOAT, Value::Float(5.0))],
        }));
        assert_eq!(c.out, [vec![health.clone()], vec![health]]);
        assert!(shared(&c));
    }

    /// A bare state carries none of the entity's data, so it is never paired:
    /// a client that could pair is sent the entity once it is described in full.
    #[test]
    fn a_bare_state_is_never_paired() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        c.positions[1] = [500.0, 64.0, 0.0];
        let mut e = state(0.0);
        e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
        c.tick(&mut level, &[&e]);
        e.idle = true;
        let bare = EntityState {
            meta: Vec::new(),
            bare: true,
            ..e.clone()
        };
        c.positions[1] = [0.0, 64.0, 0.0];
        c.tick(&mut level, &[&bare]);
        assert!(!c.trackers[1].is_tracking(7) && c.out[1].is_empty());
        c.tick(&mut level, &[&e]);
        assert!(c.trackers[1].is_tracking(7));
        let data = body(play::Clientbound::SetEntityData(SetEntityData {
            id: 7,
            values: e.meta.clone(),
        }));
        assert!(c.out[1].contains(&data));
    }

    /// ChunkMap.addEntity pairs an entity as it joined the level: one the
    /// game added after the last tick's pass (an item a landing falling
    /// block drops) is paired from where it joined, not from where its first
    /// tick took it, and its first update moves it from there; what its
    /// first tick alone carries (needs_sync) is kept. Once tracked, its own
    /// state is used again.
    #[test]
    fn an_entity_added_after_the_pass_is_paired_as_it_joined() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut joined = state(1.0);
        joined.velocity = [0.0, 0.2, 0.0];
        let mut first = state(1.5);
        first.needs_sync = true;
        let entities = vec![&first];
        let joins = level.joined_states(&entities, vec![joined.clone()]);
        assert!(joins[&7].needs_sync);
        level.joined = joins;
        assert_eq!(entities[0].position, [1.5, 64.0, 0.0]);
        c.tick(&mut level, &entities);
        let add = body(play::Clientbound::AddEntity(AddEntity {
            id: 7,
            uuid: 1,
            kind: 100,
            position: [1.0, 64.0, 0.0],
            velocity: [0.0, 0.2, 0.0],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }));
        assert_eq!(c.out[0], [add]);
        let later = state(2.0);
        let entities = vec![&later];
        assert!(level.joined_states(&entities, vec![joined]).is_empty());
        c.tick(&mut level, &entities);
        let moved = body(play::Clientbound::MoveEntityPos(MoveEntityPos(
            MoveEntity {
                id: 7,
                delta: Some(VecDelta::Linear([4096, 0, 0])),
                rotation: None,
                on_ground: true,
            },
        )));
        assert!(c.out[0].contains(&moved), "{:?}", c.out[0]);
    }

    /// An entity that joined before the tick's entity pass (a
    /// falling block from a block tick, a naturally spawned mob) has its
    /// first update in the pass that pairs it: tick 0 of its interval,
    /// after that tick's own move, which the client just paired with gets
    /// too (`tickCount % 60 == 0`). A falling block that has not moved yet
    /// at pairing (it ticks in the late pass, after this pass) waits for
    /// the next pass, whose state is after that first tick; a falling
    /// block that lands within 20 ticks is never sent another move. One
    /// added by the entities' ticks has its first update in the next pass.
    #[test]
    fn an_entity_joined_before_the_chunk_map_tick_is_updated_as_it_is_paired() {
        let mut sand = state(0.5);
        sand.kind = "minecraft:falling_block".into();
        let move_by = |dy: i16| {
            body(play::Clientbound::MoveEntityPos(MoveEntityPos(
                MoveEntity {
                    id: 7,
                    delta: Some(VecDelta::Linear([0, dy, 0])),
                    rotation: None,
                    on_ground: true,
                },
            )))
        };
        let motion = body(play::Clientbound::SetEntityMotion(SetEntityMotion {
            id: 7,
            velocity: [0.0, -0.04, 0.0],
        }));
        let passes = |synced: Vec<(i32, i32)>| {
            let mut level = Entities {
                synced,
                ..Entities::default()
            };
            let mut c = Clients::new();
            c.tick(&mut level, &[&sand]);
            let paired = c.out[0][1..].to_vec();
            let mut fallen = sand.clone();
            fallen.position[1] -= 0.04;
            fallen.velocity = [0.0, -0.04, 0.0];
            c.tick(&mut level, &[&fallen]);
            (paired, c.out[0].clone())
        };
        // Not yet fallen at pairing: its first update is the next pass's,
        // with its first tick's move and motion; then tick 20 waits.
        for synced in [vec![(i32::MIN, 7)], vec![(i32::MIN, 3), (5, 9)]] {
            assert_eq!(
                passes(synced),
                (vec![], vec![motion.clone(), move_by(-164)])
            );
        }
        // Its first update is the next pass's, after it fell.
        for synced in [vec![], vec![(i32::MIN, 6)], vec![(7, 9)]] {
            assert_eq!(
                passes(synced),
                (vec![], vec![motion.clone(), move_by(-164)])
            );
        }
    }

    /// ChunkMap.addEntity (#7461): a fresh arrow (shot point-blank into a wall)
    /// is paired with IN_GROUND=false, and its first update is deferred to the
    /// next tick's send_changes so that IN_GROUND=true arrives after the client's
    /// first tick has completed, satisfying AbstractArrow.onSyncedDataUpdated's
    /// !this.firstTick guard and triggering the shake animation.
    #[test]
    fn fresh_arrow_pairs_as_joined_and_defers_in_ground_update_to_next_tick() {
        let mut level = Entities {
            synced: vec![(i32::MIN, 7)],
            ..Entities::default()
        };
        let mut c = Clients::new();
        let mut joined = state(0.0);
        joined.kind = "minecraft:arrow".into();
        joined.meta = vec![(8, serializer::BYTE, Value::Byte(0))];

        let mut stuck = joined.clone();
        stuck.meta = vec![(8, serializer::BYTE, Value::Byte(1))];

        let entities = vec![&stuck];
        let joins = level.joined_states(&entities, vec![joined.clone()]);
        level.joined = joins;
        assert_eq!(
            level.joined[&7].meta,
            vec![(8, serializer::BYTE, Value::Byte(0))]
        );

        // Tick 0: arrow is paired. Because it's an arrow, send_changes does not run on tick 0
        // even though level.synced contains its id.
        c.tick(&mut level, &entities);
        let in_ground_true = body(play::Clientbound::SetEntityData(SetEntityData {
            id: 7,
            values: vec![(8, serializer::BYTE, Value::Byte(1))],
        }));
        assert!(!c.out[0].contains(&in_ground_true));

        // Tick 1: arrow is in the wall (IN_GROUND = true).
        let next_entities = vec![&stuck];
        c.tick(&mut level, &next_entities);

        // Tick 1 sends SetEntityData with IN_GROUND=true.
        assert!(c.out[0].contains(&in_ground_true), "{:?}", c.out[0]);
    }

    #[test]
    fn clients_lose_what_leaves_range_or_the_level_and_never_track_themselves() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut me = state(0.0);
        me.id = 1;
        me.kind = "minecraft:player".into();
        let mut e = state(0.0);
        c.tick(&mut level, &[&me, &e]);
        assert!(!c.trackers[0].is_tracking(1) && c.trackers[1].is_tracking(1));
        assert!(c.trackers[0].is_tracking(7));
        // Out of the zombie's 8 chunks: the client last had it where it started.
        let start = e.position;
        e.position[0] = 200.0;
        c.tick(&mut level, &[&me, &e]);
        assert!(!c.trackers[0].is_tracking(7));
        assert_eq!(c.gone, [start]);
        let removed = body(play::Clientbound::RemoveEntities(play::RemoveEntities {
            ids: vec![7],
        }));
        assert_eq!(c.out[0].first(), Some(&removed));
        // Gone from the level: the other client loses it too, and so does
        // the level.
        e.position[0] = 0.0;
        c.tick(&mut level, &[&me, &e]);
        assert!(c.trackers[0].is_tracking(7));
        c.tick(&mut level, &[&me]);
        assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
        assert_eq!(c.out[0].first(), Some(&removed));
        assert_eq!(level.len(), 1);
    }

    #[test]
    fn moving_viewers_track_in_the_same_order_with_distant_occupied_chunks() {
        let first = state(36.0);
        let mut second = state(-20.0);
        (second.id, second.uuid) = (8, 8);
        let near = [&first, &second];
        // A spread-out level with many more occupied chunks than either view.
        let far: Vec<_> = (100..7100)
            .map(|chunk| {
                let mut entity = state(f64::from(chunk * 16));
                (entity.id, entity.uuid) = (chunk, chunk as u128);
                entity
            })
            .collect();
        let spread: Vec<_> = near.into_iter().chain(&far).collect();
        let mut small = Entities::default();
        let mut large = Entities::default();
        let mut a = Clients::new();
        let mut b = Clients::new();

        let both_cells = [(-2, 0), (2, 0)];
        for (x, tracking, verified) in [
            (0.0, true, &[][..]),
            (0.0, true, &both_cells[..]),
            (240.0, false, &[][..]),
            (0.0, true, &[][..]),
        ] {
            a.positions[0][0] = x;
            b.positions[0][0] = x;
            a.moved[0] = true;
            b.moved[0] = true;
            a.tick(&mut small, &near);
            b.tick(&mut large, &spread);
            assert_eq!(b.out, a.out);
            for clients in [&a, &b] {
                let mut cells: Vec<_> = clients.trackers[0].verified.keys().copied().collect();
                cells.sort_unstable();
                assert_eq!(cells, verified, "verified cells at x={x}");
            }
            for entity in near {
                assert_eq!(b.trackers[0].is_tracking(entity.id), tracking);
            }
        }
    }

    /// With a chunk alias a zombie 1024 blocks on (the same place at the next alias, X repeating
    /// every 64 chunks) is in range: clients at two aliases of a place see the same mobs.
    #[test]
    fn with_a_chunk_alias_an_entity_is_tracked_at_its_nearest_alias() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut e = state(1024.0 + 3.0);
        c.tick(&mut level, &[&e]);
        assert!(
            !c.trackers[0].is_tracking(7),
            "no alias: 1024 blocks away is out of range"
        );
        level.alias = horizon_core::chunk_alias::LevelAlias::new(Some(std::sync::Arc::new(
            horizon_core::chunk_alias::RepeatX(64),
        )));
        e.position[0] -= 1.0;
        c.tick(&mut level, &[&e]);
        assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
        e.position[0] = 512.0;
        c.tick(&mut level, &[&e]);
        assert!(
            !c.trackers[0].is_tracking(7),
            "512 blocks is far at every alias"
        );
    }

    /// A tracking range a mod gave an entity (`EntityState::tracking_range`, in blocks) replaces
    /// its type's 8 chunks, and a change is met on the next tick though nothing moved: a zombie
    /// 50 blocks away is lost at 20, tracked again at 60 and at the type's own range.
    #[test]
    fn a_range_a_mod_gave_replaces_the_types_and_a_change_is_met_at_once() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut me = state(0.0);
        me.id = 1;
        me.kind = "minecraft:player".into();
        let mut e = state(50.0);
        c.tick(&mut level, &[&me, &e]);
        assert!(c.trackers[0].is_tracking(7), "the type's range");
        e.tracking_range = Some(20.0);
        c.tick(&mut level, &[&me, &e]);
        assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
        e.tracking_range = Some(60.0);
        c.tick(&mut level, &[&me, &e]);
        assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
        e.tracking_range = Some(f64::NAN);
        c.tick(&mut level, &[&me, &e]);
        assert!(
            c.trackers[0].is_tracking(7),
            "a range that is no number counts as none"
        );
        e.tracking_range = Some(20.0);
        c.tick(&mut level, &[&me, &e]);
        assert!(!c.trackers[0].is_tracking(7));
        e.tracking_range = None;
        c.tick(&mut level, &[&me, &e]);
        assert!(c.trackers[0].is_tracking(7), "the type's range again");
    }

    /// `ChunkMap.addEntity` registers only range-bearing types: a marker
    /// (tracking range 0) is never paired, even by a client standing exactly
    /// on it, where a 0-range distance test would pass. Its passengers are
    /// tracked on their own ranges, as before.
    #[test]
    fn a_marker_is_never_paired_even_under_the_client() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut marker = state(0.0);
        marker.kind = "minecraft:marker".into();
        c.tick(&mut level, &[&marker]);
        assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
        assert!(c.out[0].is_empty() && c.out[1].is_empty(), "{:?}", c.out);
        // Not paired on a later tick either.
        c.tick(&mut level, &[&marker]);
        assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
    }

    /// The blocks a range rounds to: up, none for a range that cannot be used, capped.
    #[test]
    fn a_tracking_range_rounds_up_and_a_bad_one_is_none() {
        assert_eq!(override_blocks(None), None);
        assert_eq!(override_blocks(Some(0.0)), Some(0));
        assert_eq!(override_blocks(Some(20.2)), Some(21));
        assert_eq!(override_blocks(Some(-1.0)), None);
        assert_eq!(override_blocks(Some(f64::NAN)), None);
        assert_eq!(override_blocks(Some(f64::INFINITY)), None);
        assert_eq!(override_blocks(Some(1e30)), Some(1_000_000));
    }

    #[test]
    fn entities_in_chunks_a_client_lacks_wait_for_them() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        // Two zombies in range in chunk (4, 0), which the clients don't have
        // yet, and one in chunk (0, 0).
        let mut far = state(70.0);
        let mut near = state(66.0);
        near.id = 8;
        let mut home = state(1.0);
        home.id = 9;
        c.tick(&mut level, &[&far, &near, &home]);
        for t in &c.trackers {
            assert!(!t.is_tracking(7) && !t.is_tracking(8) && t.is_tracking(9));
        }
        // The chunk arrives: both are paired, in order.
        c.chunks.insert((4, 0));
        c.tick(&mut level, &[&far, &near, &home]);
        for t in &c.trackers {
            assert!(t.is_tracking(7) && t.is_tracking(8) && t.is_tracking(9));
        }
        // One walks back into chunk (3, 0) and the other out of range.
        far.position[0] = 200.0;
        near.position[0] = 60.0;
        c.tick(&mut level, &[&far, &near, &home]);
        for t in &c.trackers {
            assert!(!t.is_tracking(7) && t.is_tracking(8) && t.is_tracking(9));
        }
    }

    /// ServerPlayer.broadcastToPlayer: a spectator is shown only to other
    /// spectators, who see everyone. Going in or out of spectator mode checks
    /// its pairs again, though nobody moved.
    #[test]
    fn spectators_are_tracked_only_by_spectators() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let player = |id: i32| {
            let mut p = state(0.0);
            (p.id, p.uuid, p.kind) = (id, id as u128, "minecraft:player".into());
            p
        };
        let (mut one, mut two) = (player(1), player(2));
        // A third player, already spectating, that neither client plays.
        let mut three = player(3);
        three.spectator = true;
        c.tick(&mut level, &[&one, &two, &three]);
        c.tick(&mut level, &[&one, &two, &three]);
        assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
        assert!(!c.trackers[0].is_tracking(3) && !c.trackers[1].is_tracking(3));
        // The second player starts spectating: the first client loses it,
        // and it sees the first player and the other spectator.
        (two.spectator, c.spectators[1]) = (true, true);
        c.tick(&mut level, &[&one, &two, &three]);
        assert!(!c.trackers[0].is_tracking(2));
        let removed = body(play::Clientbound::RemoveEntities(play::RemoveEntities {
            ids: vec![2],
        }));
        assert_eq!(c.out[0].first(), Some(&removed));
        assert!(c.trackers[1].is_tracking(1) && c.trackers[1].is_tracking(3));
        // Its armour changes go to nobody who doesn't track it.
        two.equipment.push((5, Some(Stack::new(5, 1))));
        c.tick(&mut level, &[&one, &two, &three]);
        assert!(c.out[0].is_empty());
        // The first player starts spectating too: both spectators show up.
        (one.spectator, c.spectators[0]) = (true, true);
        c.tick(&mut level, &[&one, &two, &three]);
        assert!(c.trackers[0].is_tracking(2) && c.trackers[0].is_tracking(3));
        // Both back in survival: they still see each other, and lose the
        // third player.
        (one.spectator, c.spectators[0]) = (false, false);
        (two.spectator, c.spectators[1]) = (false, false);
        c.tick(&mut level, &[&one, &two, &three]);
        assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
        assert!(!c.trackers[0].is_tracking(3) && !c.trackers[1].is_tracking(3));
    }

    /// ServerPlayer.broadcastToPlayer for a spectator: a spectator watching
    /// through a camera is hidden from the other spectators too.
    #[test]
    fn a_spectator_with_a_camera_is_hidden_from_spectators() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let player = |id: i32| {
            let mut p = state(0.0);
            (p.id, p.uuid, p.kind) = (id, id as u128, "minecraft:player".into());
            p
        };
        let (mut one, mut two) = (player(1), player(2));
        (one.spectator, two.spectator) = (true, true);
        c.spectators = [true, true];
        c.tick(&mut level, &[&one, &two]);
        c.tick(&mut level, &[&one, &two]);
        assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
        // The second spectator takes a camera: the first loses sight of it.
        two.watching = true;
        c.tick(&mut level, &[&one, &two]);
        assert!(!c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
        // Back to its own view: it shows up again.
        two.watching = false;
        c.tick(&mut level, &[&one, &two]);
        assert!(c.trackers[0].is_tracking(2));
    }

    /// A player a native mod hid is tracked only by clients whose player has
    /// at least its level, and by everyone again once shown.
    #[test]
    fn a_hidden_player_is_tracked_only_from_its_level_up() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        c.permissions = [0, 3];
        let mut op = state(0.0);
        (op.id, op.uuid, op.kind) = (9, 9, "minecraft:player".into());
        op.hidden = Some(3);
        c.tick(&mut level, &[&op]);
        c.tick(&mut level, &[&op]);
        assert!(
            !c.trackers[0].is_tracking(9),
            "a player of level 0 doesn't see it"
        );
        assert!(c.trackers[1].is_tracking(9), "an operator of level 3 does");
        // Hidden after it was seen: the client below the level loses it.
        op.hidden = None;
        c.tick(&mut level, &[&op]);
        assert!(c.trackers[0].is_tracking(9));
        op.hidden = Some(4);
        c.tick(&mut level, &[&op]);
        assert!(!c.trackers[0].is_tracking(9) && !c.trackers[1].is_tracking(9));
        // A client whose player was made an operator (its pairs checked again).
        c.permissions = [4, 3];
        c.moved = [true, false];
        c.tick(&mut level, &[&op]);
        assert!(c.trackers[0].is_tracking(9) && !c.trackers[1].is_tracking(9));
    }

    /// A player hidden by a permission node (the hub's level `u8::MAX - 1`) is tracked by a viewer
    /// the node grants; a profile refresh (`u8::MAX`, `Hub::tracker_hidden`) takes it out of that
    /// viewer's world too, so the viewer gets it again with the new profile.
    #[test]
    fn a_profile_refresh_unpairs_a_node_granted_viewer_too() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut hidden = state(0.0);
        (hidden.id, hidden.uuid, hidden.kind) = (9, 9, "minecraft:player".into());
        hidden.hidden = Some(u8::MAX - 1);
        c.trackers[1].set_sees_hidden([9].into_iter().collect());
        c.tick(&mut level, &[&hidden]);
        c.tick(&mut level, &[&hidden]);
        assert!(!c.trackers[0].is_tracking(9) && c.trackers[1].is_tracking(9));
        hidden.hidden = Some(u8::MAX);
        c.tick(&mut level, &[&hidden]);
        assert!(
            !c.trackers[1].is_tracking(9),
            "the refresh unpairs the granted viewer"
        );
        hidden.hidden = Some(u8::MAX - 1);
        c.tick(&mut level, &[&hidden]);
        assert!(c.trackers[1].is_tracking(9), "and pairs it again after");
    }

    /// `entity_set_visible_to`: an entity hidden from one client is tracked by the other and
    /// by that client again once shown, whether it was hidden before or after being paired, and
    /// whether the sweep skips whole cells or not.
    #[test]
    fn an_entity_hidden_from_one_client_is_tracked_by_the_others() {
        for cells in [false, true] {
            let mut level = Entities::default();
            let mut c = Clients::new();
            level.cells.off = !cells;
            let zombie = state(0.0);
            // Hidden before the first pass: only the second client is paired with it.
            assert!(c.trackers[0].set_entity_hidden(1, true));
            assert!(!c.trackers[0].set_entity_hidden(1, true), "already hidden");
            c.moved = [true, true];
            c.tick(&mut level, &[&zombie]);
            c.tick(&mut level, &[&zombie]);
            assert!(!c.trackers[0].is_tracking(7), "cells: {cells}");
            assert!(c.trackers[1].is_tracking(7));
            // Shown: the first client pairs with it on its next check.
            assert!(c.trackers[0].set_entity_hidden(1, false));
            c.moved = [true, false];
            c.tick(&mut level, &[&zombie]);
            assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
            // Hidden while tracked: removed from that client alone.
            assert!(c.trackers[1].set_entity_hidden(1, true));
            c.moved = [false, true];
            c.tick(&mut level, &[&zombie]);
            assert!(c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
            assert!(c.trackers[1].entity_hidden(1) && !c.trackers[0].entity_hidden(1));
            // Another entity is not affected.
            let mut pig = state(0.0);
            (pig.id, pig.uuid) = (8, 2);
            c.tick(&mut level, &[&zombie, &pig]);
            assert!(c.trackers[1].is_tracking(8));
        }
    }

    /// `player_watch_entity_data`: the data kept for one client is put over what the game sends
    /// that client (its pairing, which sent no data, and a later change), while the other
    /// client gets the real values; letting go gives them back at the next change.
    #[test]
    fn data_kept_for_one_client_is_put_over_the_games_own() {
        let data = |out: &[Vec<u8>]| -> Vec<Vec<(u8, i32, Value)>> {
            out.iter()
                .filter_map(|b| {
                    let mut r = horizon_protocol::buf::Reader::new(b);
                    let id = r.varint().ok()?;
                    match play::Clientbound::decode(id, &b[r.position()..]).ok()? {
                        play::Clientbound::SetEntityData(d) => Some(d.values),
                        _ => None,
                    }
                })
                .collect()
        };
        let kept = (0, serializer::BYTE, Value::Byte(0x40));
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut zombie = state(0.0);
        assert!(!c.trackers[0].watch_entity_data(1, Some(vec![kept.clone()])));
        c.moved = [true, true];
        c.tick(&mut level, &[&zombie]);
        assert_eq!(data(&c.out[0]), vec![vec![kept.clone()]], "pairing");
        assert!(data(&c.out[1]).is_empty());
        c.moved = [false; 2];
        c.tick(&mut level, &[&zombie]);
        // A change of the flags byte and another entry: the kept byte stays, the rest is real.
        zombie.meta = vec![
            (0, serializer::BYTE, Value::Byte(2)),
            (9, serializer::FLOAT, Value::Float(3.0)),
        ];
        c.tick(&mut level, &[&zombie]);
        assert_eq!(
            data(&c.out[0]),
            vec![vec![
                kept.clone(),
                (9, serializer::FLOAT, Value::Float(3.0))
            ]]
        );
        assert_eq!(
            data(&c.out[1]),
            vec![vec![
                (0, serializer::BYTE, Value::Byte(2)),
                (9, serializer::FLOAT, Value::Float(3.0))
            ]]
        );
        // Let go: the next change is the real one again.
        assert!(c.trackers[0].watch_entity_data(1, None));
        assert!(!c.trackers[0].watch_entity_data(1, None));
        zombie.meta[0].2 = Value::Byte(0);
        c.tick(&mut level, &[&zombie]);
        assert_eq!(
            data(&c.out[0]),
            vec![vec![(0, serializer::BYTE, Value::Byte(0))]]
        );
    }

    /// A client's fake entity ids are far above the level's, each one is its own, the client
    /// holds a limited number, and a dropped one can be told apart from one never held.
    #[test]
    fn fake_entity_ids_are_apart_and_limited() {
        let mut t = Tracker::default();
        let first = t.client_entity_add().unwrap();
        let second = t.client_entity_add().unwrap();
        assert!(first >= CLIENT_ENTITY_BASE && second != first);
        assert!(t.client_entity_held(first) && !t.client_entity_held(first + 100));
        assert!(t.client_entity_drop(first) && !t.client_entity_drop(first));
        while t.client_entity_add().is_some() {}
        assert_eq!(t.client_entities.len(), CLIENT_ENTITY_MAX);
        assert!(t.client_entity_drop(second));
        assert!(t.client_entity_add().is_some());
    }

    #[test]
    fn pairing_and_unpairing_are_kept_for_the_game() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let zombie = state(0.0);
        c.tick(&mut level, &[&zombie]);
        c.tick(&mut level, &[&zombie]);
        // Both clients were paired with it, once.
        for t in &mut c.trackers {
            let events = t.take_events();
            assert_eq!(events.len(), 1, "{events:?}");
            assert!(events[0].start && events[0].entity == 7);
            assert_eq!(&*events[0].tracked.kind, "minecraft:zombie");
            assert_eq!(events[0].tracked.uuid, 1);
            assert!(t.take_events().is_empty());
        }
        // It leaves the level: both clients lose it.
        c.tick(&mut level, &[]);
        for t in &mut c.trackers {
            let events = t.take_events();
            assert!(
                matches!(&events[..], [e] if !e.start && e.entity == 7),
                "{events:?}"
            );
        }
        // Back, then forgotten and cleared without a tick.
        c.tick(&mut level, &[&zombie]);
        c.tick(&mut level, &[&zombie]);
        c.trackers[0].take_events();
        c.trackers[1].take_events();
        assert!(c.trackers[0].forget(7));
        c.trackers[1].clear();
        for t in &mut c.trackers {
            let events = t.take_events();
            assert!(
                matches!(&events[..], [e] if !e.start && e.entity == 7),
                "{events:?}"
            );
        }
    }

    #[test]
    fn a_forgotten_entity_is_paired_again_at_the_next_tick() {
        // A respawned player: the hub removes it from the other clients and
        // forgets it, and the next tick pairs it again as a new entity.
        let mut level = Entities::default();
        let mut c = Clients::new();
        let mut player = state(0.0);
        player.id = 1;
        player.kind = "minecraft:player".into();
        c.tick(&mut level, &[&player]);
        c.tick(&mut level, &[&player]);
        assert!(c.trackers[1].forget(1));
        assert!(!c.trackers[1].forget(1));
        c.tick(&mut level, &[&player]);
        assert!(c.trackers[1].is_tracking(1));
        let paired = c.out[1]
            .first()
            .and_then(|p| play::Clientbound::decode(i32::from(p[0]), &p[1..]).ok());
        assert!(
            matches!(paired, Some(play::Clientbound::AddEntity(ref a)) if a.id == 1),
            "{paired:?}"
        );
    }
    /// `entity_set_disguise`: the clients tracking an entity lose it and are paired with it again,
    /// their tracking stopping and starting, and another entity is left alone.
    #[test]
    fn a_changed_disguise_sends_the_entity_to_its_trackers_again() {
        let mut level = Entities::default();
        let mut c = Clients::new();
        let zombie = state(0.0);
        let mut pig = state(0.0);
        (pig.id, pig.uuid) = (8, 2);
        c.tick(&mut level, &[&zombie, &pig]);
        c.tick(&mut level, &[&zombie, &pig]);
        for t in &mut c.trackers {
            t.take_events();
        }
        c.tick_repairing(&mut level, &[&zombie, &pig], &[1]);
        let decoded = |bytes: &Vec<u8>| play::Clientbound::decode(i32::from(bytes[0]), &bytes[1..]);
        for (i, t) in c.trackers.iter_mut().enumerate() {
            assert!(t.is_tracking(7) && t.is_tracking(8));
            let events: Vec<_> = t
                .take_events()
                .iter()
                .map(|e| (e.start, e.entity))
                .collect();
            assert_eq!(events, [(false, 7), (true, 7)], "client {i}");
            let packets: Vec<_> = c.out[i].iter().map(decoded).collect();
            assert!(
                matches!(&packets[0], Ok(play::Clientbound::RemoveEntities(r)) if r.ids == [7]),
                "{packets:?}"
            );
            assert!(
                packets
                    .iter()
                    .any(|p| matches!(p, Ok(play::Clientbound::AddEntity(a)) if a.id == 7)),
                "{packets:?}"
            );
            assert!(
                !packets
                    .iter()
                    .any(|p| matches!(p, Ok(play::Clientbound::AddEntity(a)) if a.id == 8)),
                "the pig was not touched"
            );
        }
    }

    #[test]
    fn sparse_held_reset_prevents_chunk_leakage_across_viewers_in_same_worker_chunk() {
        // 8 viewers all processed in a single 16-viewer `par_chunks_mut` worker chunk:
        // overlapping, disjoint, and empty chunk sets so any leaked `1` (not held) or
        // `2` (held) from viewer `i` to viewer `i + 1` causes an immediate mismatch.
        let entity_chunks = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (2, 0)];
        let mut all: Vec<EntityState> = entity_chunks
            .iter()
            .enumerate()
            .flat_map(|(ci, &(cx, cz))| {
                (0..3).map(move |j| {
                    let id = 100 + (ci as i32) * 10 + j;
                    let mut e = state(f64::from(cx * 16 + 4 + j * 2));
                    e.id = id;
                    e.uuid = id as u128;
                    e.position[2] = f64::from(cz * 16 + 8);
                    e
                })
            })
            .collect();

        // Include each viewer's own stationary entity in `all` so after tick 0 `states`
        // finds `v.entity_id` with `!is_moved[s.index]`, making `all == false` on tick 2 and
        // exercising both incremental branches (dense `seen.len() * 4 > probes.len()` and sparse
        // `seen.len() * 4 <= probes.len()`) with `Some(&mut touched)`.
        for k in 0..8 {
            let id = 1 + k;
            let mut e = state(8.0);
            e.id = id;
            e.uuid = id as u128;
            e.position[2] = 8.0;
            all.push(e);
        }

        let viewer_chunk_sets: Vec<crate::fast_hash::FxHashSet<(i32, i32)>> = vec![
            [(0, 0), (1, 0)].into_iter().collect(),
            [(-1, 0), (0, 1)].into_iter().collect(), // disjoint from viewer 0
            [(0, 0), (-1, 0), (2, 0)].into_iter().collect(), // overlaps 0 and 1
            crate::fast_hash::FxHashSet::default(),  // empty
            [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (2, 0)]
                .into_iter()
                .collect(), // all chunks (dense incremental branch)
            [(0, -1)].into_iter().collect(), // single chunk after full-set viewer (sparse incremental branch)
            [(1, 0), (2, 0)].into_iter().collect(),
            [(0, 0)].into_iter().collect(),
        ];

        let mut level = Entities::default();
        let mut trackers: Vec<Tracker> = (0..viewer_chunk_sets.len())
            .map(|_| Tracker::default())
            .collect();
        let mut outs: Vec<Vec<crate::lan::Body>> = vec![Vec::new(); viewer_chunk_sets.len()];

        for tick in 0..4 {
            // Move one entity into a different chunk on tick 2 to exercise both incremental paths.
            if tick == 2 {
                all[0].position[0] = 36.0; // moves from (0, 0) to (2, 0)
            }
            let refs: Vec<&EntityState> = all.iter().collect();
            for out in &mut outs {
                out.clear();
            }
            let mut viewers: Vec<Viewer> = trackers
                .iter_mut()
                .zip(outs.iter_mut())
                .zip(&viewer_chunk_sets)
                .enumerate()
                .map(|(k, ((tracker, out), chunks))| Viewer {
                    entity_id: 1 + k as i32,
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    sources: None,
                    spectator: false,
                    permission: 0,
                    moved: tick == 0 || (tick == 1 && k % 2 == 0),
                    position: [8.0, 64.0, 8.0],
                    view_distance: 8,
                    chunks,
                    tracker,
                    out,
                    gone: None,
                })
                .collect();
            level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));

            // Compare each viewer's tracked set against the fresh-per-viewer oracle.
            for (k, (tracker, chunks)) in trackers.iter().zip(&viewer_chunk_sets).enumerate() {
                let viewer_id = 1 + k as i32;
                let mut expected: Vec<i32> = all
                    .iter()
                    .filter(|e| {
                        if e.id == viewer_id {
                            return false;
                        }
                        let c = (
                            (e.position[0].floor() as i32) >> 4,
                            (e.position[2].floor() as i32) >> 4,
                        );
                        chunks.contains(&c)
                    })
                    .map(|e| e.id)
                    .collect();
                expected.sort_unstable();
                let mut actual: Vec<i32> = tracker.seen.keys().copied().collect();
                actual.sort_unstable();
                assert_eq!(actual, expected, "tick {tick}, viewer {k}");
            }
        }
    }

    #[test]
    fn starts_scratch_does_not_leak_when_viewer_is_removed_between_ticks() {
        let chunks_a: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        let chunks_b: crate::fast_hash::FxHashSet<(i32, i32)> = [(2, 0)].into_iter().collect();
        let mut level = Entities::default();
        let mut trackers = [Tracker::default(), Tracker::default()];
        let mut outs: [Vec<crate::lan::Body>; 2] = [Vec::new(), Vec::new()];

        let mut entities: Vec<EntityState> = (0..4)
            .map(|i| {
                let mut e = state(4.0 + f64::from(i));
                e.id = 10 + i;
                e.uuid = (10 + i) as u128;
                e
            })
            .collect();
        let mut far = state(36.0);
        far.id = 50;
        far.uuid = 50;
        entities.push(far);

        // Tick 1: viewer 0 sees chunk (0, 0) (ids 10..=13); viewer 1 sees chunk (2, 0) (id 50).
        {
            let refs: Vec<&EntityState> = entities.iter().collect();
            let (t0, t1) = trackers.split_at_mut(1);
            let (o0, o1) = outs.split_at_mut(1);
            let mut viewers = vec![
                Viewer {
                    entity_id: 1,
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    sources: None,
                    spectator: false,
                    permission: 0,
                    moved: true,
                    position: [8.0, 64.0, 8.0],
                    view_distance: 4,
                    chunks: &chunks_a,
                    tracker: &mut t0[0],
                    out: &mut o0[0],
                    gone: None,
                },
                Viewer {
                    entity_id: 2,
                    horizon: true,
                    head_sync: false,
                    general_entity: false,
                    sources: None,
                    spectator: false,
                    permission: 0,
                    moved: true,
                    position: [36.0, 64.0, 8.0],
                    view_distance: 4,
                    chunks: &chunks_b,
                    tracker: &mut t1[0],
                    out: &mut o1[0],
                    gone: None,
                },
            ];
            level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
        }
        assert_eq!(trackers[0].seen.len(), 4);
        assert_eq!(
            trackers[1].seen.keys().copied().collect::<Vec<_>>(),
            vec![50]
        );

        // Tick 2: remove viewer 0 so viewer 1 shifts into slot 0 of `starts_scratch`, and add a
        // new entity in chunk (2, 0). Viewer 1 must track only (2, 0) entities (50 and 99), with
        // no stale starts leaked from viewer 0's previous slot-0 entries.
        let mut extra = state(38.0);
        extra.id = 99;
        extra.uuid = 99;
        entities.push(extra);
        outs[1].clear();
        {
            let refs: Vec<&EntityState> = entities.iter().collect();
            let mut viewers = vec![Viewer {
                entity_id: 2,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: true,
                position: [36.0, 64.0, 8.0],
                view_distance: 4,
                chunks: &chunks_b,
                tracker: &mut trackers[1],
                out: &mut outs[1],
                gone: None,
            }];
            level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
        }
        let mut actual: Vec<i32> = trackers[1].seen.keys().copied().collect();
        actual.sort_unstable();
        assert_eq!(actual, vec![50, 99]);
    }
}
