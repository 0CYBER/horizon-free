//! Hashing, sinks, and entry types for the per-level-tick state digest.
use super::dump::{EntityDumpRow, build_entity_dump_row, dump_sink, uuid_string};
use horizon_core::{geometry::Vec3, nbt::Tag, random::LegacyRandom};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    sync::{
        LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

pub struct Sink {
    pub out: std::io::BufWriter<std::fs::File>,
    pub detail: bool,
    pub nanos: u128,
    pub lines: u64,
}

pub fn sink() -> Option<&'static Mutex<Sink>> {
    static SINK: OnceLock<Option<Mutex<Sink>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os("HORIZON_STATE_DIGEST")?;
        let file = std::fs::File::create(&path).ok()?;
        Some(Mutex::new(Sink {
            out: std::io::BufWriter::new(file),
            detail: std::env::var("HORIZON_STATE_DIGEST_DETAIL").is_ok_and(|v| v == "1"),
            nanos: 0,
            lines: 0,
        }))
    })
    .as_ref()
}

/// `JoinSeq::upcoming()` at `digest-sync`: join numbers are hashed relative to it, as the counter is process-wide.
static JOIN_BASE: AtomicU64 = AtomicU64::new(0);

pub fn reset_join_base(upcoming: u64) {
    JOIN_BASE.store(upcoming, Ordering::Relaxed);
}

fn relative(seq: u64) -> u64 {
    seq.wrapping_sub(JOIN_BASE.load(Ordering::Relaxed))
}

/// Set by `digest-sync` on the integrated server. The join counter is one per process, and the window's own
/// client world joins entities into it between the server thread's joins, so its numbers are not
/// reproducible there. The digest then hashes the entity's place in the join-order walk instead, which keeps the order.
static RANKED_JOINS: AtomicBool = AtomicBool::new(false);

pub fn set_rank_joins(ranked: bool) {
    RANKED_JOINS.store(ranked, Ordering::Relaxed);
}

/// What the digest records of a join number: the number relative to the sync, or the entity's rank in the walk.
pub fn join_key(seq: u64, rank: u64) -> u64 {
    if RANKED_JOINS.load(Ordering::Relaxed) {
        rank
    } else {
        relative(seq)
    }
}

pub fn dispatch_enabled() -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("HORIZON_STATE_DUMP_DISPATCH").is_ok_and(|v| v == "1")
            && dump_sink().is_some()
    });
    *ENABLED
}

pub fn format_dispatch_event(
    passenger: bool,
    native_type: &str,
    uuid: Option<[i32; 4]>,
) -> serde_json::Value {
    serde_json::json!({
        "passenger": passenger,
        "type": native_type,
        "uuid": uuid.map(uuid_string),
    })
}

pub fn hasher() -> DefaultHasher {
    DefaultHasher::new()
}

pub fn vec3(h: &mut impl Hasher, v: Vec3) {
    v.x.to_bits().hash(h);
    v.y.to_bits().hash(h);
    v.z.to_bits().hash(h);
}

pub fn random_words(r: &LegacyRandom) -> (u64, Option<u64>) {
    (r.state(), r.cached_gaussian().map(f64::to_bits))
}

/// Accumulated entity-walk digest state across all live entities in a tick.
pub struct WalkAccumulator<H> {
    pub entities: DefaultHasher,
    pub randoms: DefaultHasher,
    pub count: u64,
    pub with_random: u64,
    pub dump_entities: Vec<serde_json::Value>,
    pub details: String,
    pub tape_handles: Vec<(H, Option<String>)>,
}

impl<H> Default for WalkAccumulator<H> {
    fn default() -> Self {
        Self {
            entities: hasher(),
            randoms: hasher(),
            count: 0,
            with_random: 0,
            dump_entities: Vec::new(),
            details: String::new(),
            tape_handles: Vec::new(),
        }
    }
}

impl<H> WalkAccumulator<H> {
    pub fn reset(&mut self) {
        self.dump_entities.clear();
        self.details.clear();
        self.tape_handles.clear();
        self.entities = hasher();
        self.randoms = hasher();
        self.count = 0;
        self.with_random = 0;
    }

    pub fn record_entity<D: Hash>(&mut self, handle: H, input: EntityWalkInput<'_, D>) {
        let mut one = hasher();
        input.discriminant.hash(&mut one);
        input.native_type.hash(&mut one);
        input.id.hash(&mut one);
        join_key(input.seq, self.count).hash(&mut one);
        vec3(&mut one, input.position);
        vec3(&mut one, input.velocity);
        let [yaw, pitch] = input.rotation;
        yaw.to_bits().hash(&mut one);
        pitch.to_bits().hash(&mut one);
        input.health_bits.hash(&mut one);
        input.is_removed.hash(&mut one);
        input.extra.hash(&mut one);
        let one = one.finish();
        one.hash(&mut self.entities);
        self.count += 1;
        let random = input.own_random.map(random_words);
        if input.tape_on {
            self.tape_handles
                .push((handle, input.uuid.map(uuid_string)));
        }
        if input.dumping {
            self.dump_entities
                .push(build_entity_dump_row(&EntityDumpRow {
                    id: input.id,
                    native_type: input.native_type,
                    position: input.position,
                    velocity: input.velocity,
                    rotation: input.rotation,
                    is_living: input.is_living,
                    health_bits: input.health_bits,
                    own_random: input.own_random,
                    uuid: input.uuid,
                }));
        }
        if let Some(words) = random {
            input.id.hash(&mut self.randoms);
            words.hash(&mut self.randoms);
            self.with_random += 1;
        }
        if input.detail {
            let (p, v) = (input.position, input.velocity);
            self.details.push_str(&format!(
                "  e {} {} id={} join={} pos={:?} vel={:?} rot={:?} health={:?} removed={} extra={} random={:?}\n",
                self.count - 1,
                input.native_type,
                input.id,
                join_key(input.seq, self.count - 1),
                [p.x, p.y, p.z],
                [v.x, v.y, v.z],
                input.rotation,
                input.health_bits,
                input.is_removed,
                input.extra,
                random,
            ));
        }
    }
}

pub struct EntityWalkInput<'a, D> {
    pub discriminant: D,
    pub native_type: &'a str,
    pub id: u32,
    pub seq: u64,
    pub position: Vec3,
    pub velocity: Vec3,
    pub rotation: [f32; 2],
    pub health_bits: Option<u64>,
    pub is_living: bool,
    pub is_removed: bool,
    pub extra: i64,
    pub own_random: Option<&'a LegacyRandom>,
    pub uuid: Option<[i32; 4]>,
    pub tape_on: bool,
    pub dumping: bool,
    pub detail: bool,
}

/// Hash a block entity entry into `block_entities` and optionally append a detail line.
pub fn record_block_entity_digest(
    block_entities: &mut DefaultHasher,
    pos: (i32, i32, i32),
    slot: u32,
    name: &str,
    tag: &Tag,
    detail: bool,
    details: &mut String,
) {
    let mut one = hasher();
    pos.hash(&mut one);
    slot.hash(&mut one);
    name.hash(&mut one);
    tag.hash(&mut one);
    let one = one.finish();
    one.hash(block_entities);
    if detail {
        details.push_str(&format!("  be {pos:?} slot={slot} {name} {one:016x}\n"));
    }
}

/// Inputs to render one per-tick digest line.
pub struct DigestLineInput<'a> {
    pub game_time: i64,
    pub dim_id: &'a str,
    pub running: Option<bool>,
    pub entity_count: u64,
    pub entities_hash: u64,
    pub with_random: u64,
    pub randoms_hash: u64,
    pub be_count: u64,
    pub block_entities_hash: u64,
    pub player_count: u64,
    pub players_hash: u64,
    pub seat_count: u64,
    pub seats_hash: u64,
    pub retained_count: u64,
    pub retained_hash: u64,
    pub level_random: (u64, Option<u64>),
    pub random_tick_value: i32,
    pub next_entity: u32,
    pub next_join: u64,
    pub block_ticks_len: usize,
    pub fluid_ticks_len: usize,
    pub ticks_hash: u64,
    pub walk_error: Option<&'a str>,
}

pub fn format_digest_line(input: &DigestLineInput<'_>) -> String {
    format!(
        "tick={} dim={} run={} entities={}:{:016x} randoms={}:{:016x} \
         block_entities={}:{:016x} players={}:{:016x} \
         seats={}:{:016x} retained={}:{:016x} \
         level_random={:012x}/{:?}/{} counters={}/{} \
         scheduled={}/{}:{:016x}{}\n",
        input.game_time,
        input.dim_id,
        match input.running {
            Some(true) => "1",
            Some(false) => "0",
            None => "-",
        },
        input.entity_count,
        input.entities_hash,
        input.with_random,
        input.randoms_hash,
        input.be_count,
        input.block_entities_hash,
        input.player_count,
        input.players_hash,
        input.seat_count,
        input.seats_hash,
        input.retained_count,
        input.retained_hash,
        input.level_random.0,
        input.level_random.1,
        input.random_tick_value,
        input.next_entity,
        input.next_join,
        input.block_ticks_len,
        input.fluid_ticks_len,
        input.ticks_hash,
        input
            .walk_error
            .map_or(String::new(), |e| format!(" walk_error={e}")),
    )
}

pub fn write_digest_line(sink: &mut Sink, elapsed: Duration, line: &str, details: &str) {
    sink.nanos += elapsed.as_nanos();
    sink.lines += 1;
    let (nanos, lines) = (sink.nanos, sink.lines);
    let _ = sink.out.write_all(line.as_bytes());
    let _ = sink.out.write_all(details.as_bytes());
    let _ = writeln!(sink.out, "  cost_total_ns={nanos} lines={lines}");
    let _ = sink.out.flush();
}

pub struct PlayerDigestEntry {
    pub sort_key: (u8, u128, i32, u32),
    pub label: String,
    pub name: String,
    pub entity_id: i32,
    pub placed: bool,
    pub dead: bool,
    pub death_time: u32,
    pub game_mode: i32,
    pub ticks: u64,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub rot: [f32; 3],
    pub on_ground: bool,
    pub is_passenger: bool,
    pub flags: u8,
    pub fire_ticks: i32,
    pub air: i32,
    pub fall_distance: f64,
    pub health: f32,
    pub absorption: f32,
    pub food: i32,
    pub saturation: f32,
    pub xp_level: i32,
    pub xp_total: i32,
    pub score: i32,
    pub vehicle: Option<u32>,
    pub vehicle_order: i64,
    pub random: Option<(u64, Option<u64>)>,
}

pub fn hash_players(
    entries: &mut [PlayerDigestEntry],
    detail: bool,
    details: &mut String,
) -> (u64, u64) {
    entries.sort_by_key(|e| e.sort_key);
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        entry.label.hash(&mut one);
        entry.name.hash(&mut one);
        entry.entity_id.hash(&mut one);
        entry.placed.hash(&mut one);
        entry.dead.hash(&mut one);
        entry.death_time.hash(&mut one);
        entry.game_mode.hash(&mut one);
        entry.ticks.hash(&mut one);
        for v in entry.pos {
            v.to_bits().hash(&mut one);
        }
        for v in entry.vel {
            v.to_bits().hash(&mut one);
        }
        for v in entry.rot {
            v.to_bits().hash(&mut one);
        }
        entry.on_ground.hash(&mut one);
        entry.is_passenger.hash(&mut one);
        entry.flags.hash(&mut one);
        entry.fire_ticks.hash(&mut one);
        entry.air.hash(&mut one);
        entry.fall_distance.to_bits().hash(&mut one);
        entry.health.to_bits().hash(&mut one);
        entry.absorption.to_bits().hash(&mut one);
        entry.food.hash(&mut one);
        entry.saturation.to_bits().hash(&mut one);
        entry.xp_level.hash(&mut one);
        entry.xp_total.hash(&mut one);
        entry.score.hash(&mut one);
        entry.vehicle.hash(&mut one);
        entry.vehicle_order.hash(&mut one);
        entry.random.hash(&mut one);
        one.finish().hash(&mut group);
        if detail {
            details.push_str(&format!(
                "  p {} name={} id={} placed={} dead={} death_time={} mode={} ticks={} \
                 pos={:?} vel={:?} rot={:?} ground={} passenger={} flags={} fire={} air={} \
                 fall={} health={} absorption={} food={} sat={} xp={}/{} score={} \
                 vehicle={:?} order={} random={:?}\n",
                entry.label,
                entry.name,
                entry.entity_id,
                entry.placed,
                entry.dead,
                entry.death_time,
                entry.game_mode,
                entry.ticks,
                entry.pos,
                entry.vel,
                entry.rot,
                entry.on_ground,
                entry.is_passenger,
                entry.flags,
                entry.fire_ticks,
                entry.air,
                entry.fall_distance,
                entry.health,
                entry.absorption,
                entry.food,
                entry.saturation,
                entry.xp_level,
                entry.xp_total,
                entry.score,
                entry.vehicle,
                entry.vehicle_order,
                entry.random,
            ));
        }
    }
    (entries.len() as u64, group.finish())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SeatSlotDigest {
    Live(u32),
    Saved(u64),
}

pub enum SeatDigestEntry {
    PassengerSlots {
        vehicle: u32,
        slots: Vec<SeatSlotDigest>,
    },
    MobSeat {
        id: u32,
        mount: Option<u32>,
        order: i64,
        rider: Option<u32>,
    },
    PlayerSeat {
        player: String,
        vehicle: u32,
        order: i64,
    },
    ProjectileOwner {
        id: u32,
        owner: Option<horizon_client_core::who::Who>,
        owner_vehicle: Option<u32>,
        owner_uuid: Option<[i32; 4]>,
        guest: Option<u32>,
    },
    MobOwner {
        id: u32,
        owner: [i32; 4],
    },
}

impl SeatDigestEntry {
    fn sort_key(&self) -> (u8, u32, &str) {
        match self {
            Self::PassengerSlots { vehicle, .. } => (0, *vehicle, ""),
            Self::MobSeat { id, .. } => (1, *id, ""),
            Self::PlayerSeat {
                player, vehicle, ..
            } => (2, *vehicle, player.as_str()),
            Self::ProjectileOwner { id, .. } => (3, *id, ""),
            Self::MobOwner { id, .. } => (4, *id, ""),
        }
    }
}

pub fn hash_tag(tag: &Tag) -> u64 {
    let mut h = hasher();
    tag.hash(&mut h);
    h.finish()
}

pub fn hash_seats(
    entries: &mut [SeatDigestEntry],
    detail: bool,
    details: &mut String,
) -> (u64, u64) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        match entry {
            SeatDigestEntry::PassengerSlots { vehicle, slots } => {
                0u8.hash(&mut one);
                vehicle.hash(&mut one);
                slots.hash(&mut one);
                if detail {
                    let rendered: Vec<String> = slots
                        .iter()
                        .map(|s| match s {
                            SeatSlotDigest::Live(id) => format!("live:{id}"),
                            SeatSlotDigest::Saved(h) => format!("saved:{h:016x}"),
                        })
                        .collect();
                    details.push_str(&format!(
                        "  s slot:{vehicle} count={} entries=[{}]\n",
                        slots.len(),
                        rendered.join(","),
                    ));
                }
            }
            SeatDigestEntry::MobSeat {
                id,
                mount,
                order,
                rider,
            } => {
                1u8.hash(&mut one);
                id.hash(&mut one);
                mount.hash(&mut one);
                order.hash(&mut one);
                rider.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s mob_seat:{id} mount={mount:?} order={order} rider={rider:?}\n",
                    ));
                }
            }
            SeatDigestEntry::PlayerSeat {
                player,
                vehicle,
                order,
            } => {
                2u8.hash(&mut one);
                player.hash(&mut one);
                vehicle.hash(&mut one);
                order.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s player_seat:{player} vehicle={vehicle} order={order}\n",
                    ));
                }
            }
            SeatDigestEntry::ProjectileOwner {
                id,
                owner,
                owner_vehicle,
                owner_uuid,
                guest,
            } => {
                3u8.hash(&mut one);
                id.hash(&mut one);
                owner.hash(&mut one);
                owner_vehicle.hash(&mut one);
                owner_uuid.hash(&mut one);
                guest.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s proj_owner:{id} owner={owner:?} owner_vehicle={owner_vehicle:?} \
                         owner_uuid={:?} guest={guest:?}\n",
                        owner_uuid.map(uuid_string),
                    ));
                }
            }
            SeatDigestEntry::MobOwner { id, owner } => {
                4u8.hash(&mut one);
                id.hash(&mut one);
                owner.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  s mob_owner:{id} owner={}\n",
                        uuid_string(*owner),
                    ));
                }
            }
        }
        one.finish().hash(&mut group);
    }
    (entries.len() as u64, group.finish())
}

pub enum RetainedDigestEntry {
    OffLevel {
        id: u32,
        kind: &'static str,
        native_type: String,
        pos: [f64; 3],
        vel: [f64; 3],
        rot: [f32; 2],
        health_bits: Option<u64>,
        removed: bool,
        mount: Option<u32>,
        vehicle_order: i64,
        random: Option<(u64, Option<u64>)>,
    },
    RemovedVehicle {
        id: u32,
        kind: &'static str,
        native_type: String,
        pos: [f64; 3],
        vel: [f64; 3],
        rot: [f32; 2],
    },
    PendingRemoval(String),
    DestroyingVehicle(String),
}

impl RetainedDigestEntry {
    fn sort_key(&self) -> (u8, u32, &str) {
        match self {
            Self::OffLevel { id, kind, .. } => (0, *id, kind),
            Self::RemovedVehicle { id, kind, .. } => (1, *id, kind),
            Self::PendingRemoval(target) => (2, 0, target.as_str()),
            Self::DestroyingVehicle(target) => (3, 0, target.as_str()),
        }
    }
}

pub fn hash_retained(
    entries: &mut [RetainedDigestEntry],
    detail: bool,
    details: &mut String,
) -> (u64, u64) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    let mut group = hasher();
    for entry in entries.iter() {
        let mut one = hasher();
        match entry {
            RetainedDigestEntry::OffLevel {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
                health_bits,
                removed,
                mount,
                vehicle_order,
                random,
            } => {
                0u8.hash(&mut one);
                id.hash(&mut one);
                kind.hash(&mut one);
                native_type.hash(&mut one);
                for v in *pos {
                    v.to_bits().hash(&mut one);
                }
                for v in *vel {
                    v.to_bits().hash(&mut one);
                }
                for v in *rot {
                    v.to_bits().hash(&mut one);
                }
                health_bits.hash(&mut one);
                removed.hash(&mut one);
                mount.hash(&mut one);
                vehicle_order.hash(&mut one);
                random.hash(&mut one);
                if detail {
                    details.push_str(&format!(
                        "  r off_level:{id} kind={kind} type={native_type} pos={pos:?} \
                         vel={vel:?} rot={rot:?} health={health_bits:?} removed={removed} \
                         mount={mount:?} order={vehicle_order} random={random:?}\n",
                    ));
                }
            }
            RetainedDigestEntry::RemovedVehicle {
                id,
                kind,
                native_type,
                pos,
                vel,
                rot,
            } => {
                1u8.hash(&mut one);
                id.hash(&mut one);
                kind.hash(&mut one);
                native_type.hash(&mut one);
                for v in *pos {
                    v.to_bits().hash(&mut one);
                }
                for v in *vel {
                    v.to_bits().hash(&mut one);
                }
                for v in *rot {
                    v.to_bits().hash(&mut one);
                }
                if detail {
                    details.push_str(&format!(
                        "  r removed_vehicle:{id} kind={kind} type={native_type} pos={pos:?} \
                         vel={vel:?} rot={rot:?}\n",
                    ));
                }
            }
            RetainedDigestEntry::PendingRemoval(target) => {
                2u8.hash(&mut one);
                target.hash(&mut one);
                if detail {
                    details.push_str(&format!("  r pending_removal:{target}\n"));
                }
            }
            RetainedDigestEntry::DestroyingVehicle(target) => {
                3u8.hash(&mut one);
                target.hash(&mut one);
                if detail {
                    details.push_str(&format!("  r destroying_vehicle:{target}\n"));
                }
            }
        }
        one.finish().hash(&mut group);
    }
    (entries.len() as u64, group.finish())
}

/// Every queued tick of `ticks`, in a fixed order.
pub fn sorted_ticks(ticks: &horizon_core::ticks::LevelTicks) -> Vec<(i64, u32, [i32; 3], i8, i64)> {
    let mut all: Vec<_> = ticks
        .all_queued()
        .map(|t| {
            (
                t.trigger_tick,
                t.kind.0,
                [t.pos.x, t.pos.y, t.pos.z],
                t.priority as i8,
                t.sub_tick_order,
            )
        })
        .collect();
    all.sort_unstable();
    all
}
