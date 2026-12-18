//! Per-tick LAN tracked-entity encode baseline, through the real tracking
//! path (`lan::entity::Entities::tick`, the `ChunkMap`/`ServerEntity` sends
//! a LAN host runs) with no sockets opened:
//!
//! ```text
//! cargo run --profile fast -p horizon-client-lib --example lan_entity_bench -- --json --repeats 7
//! cargo run --profile fast -p horizon-client-lib --example lan_entity_bench -- --small --json
//! ```
//!
//! Fixed-seed fixtures: 128 and 2048 tracked entities (plus the one viewer
//! player they are tracked by) at deterministic positions with varied kinds,
//! metadata serializers, attributes and equipment. Each repeat rebuilds the
//! scene and replays the same per-tick mutations, so the SHA-256 of every
//! wire packet byte produced in the measured ticks must be identical across
//! repeats; a mismatch exits non-zero. Setup and fixture mutation happen
//! outside the timed region; the timer wraps only `Entities::tick`.
//!
//! Phases, in report order: `pairing` (the first tick: AddEntity plus its
//! metadata, attributes and equipment), `still`, `moving` (position,
//! rotation, head and velocity changes), `metadata`, `attributes`,
//! `equipment`, and `mixed` (all of them in one tick). `--small` is the
//! fixed reduced workload for a profiler such as callgrind: 128 entities,
//! one repeat, four measured ticks per non-pairing phase (pairing keeps its
//! eight one-tick scenes per repeat).

extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    fast_hash::FxHashSet,
    lan::{
        Body,
        entity::{Entities, EntityState, Riding, Tracker, Viewer},
    },
};
use horizon_core::nbt::Tag;
use horizon_protocol::{
    entity_data::{Particle, ParticleData, Value, serializer},
    item::{Component, Stack, component},
    packets::play::{AttributeModifier, AttributeSnapshot},
};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, error::Error, hint::black_box, time::Instant};

const SEED: u64 = 0x4c41_4e45_4e54_4943; // "LANENTIC"
const VIEWER_ID: i32 = 1;
const VIEW_DISTANCE: i32 = 12;

const LIVING: &[&str] = &[
    "minecraft:zombie",
    "minecraft:skeleton",
    "minecraft:creeper",
    "minecraft:spider",
    "minecraft:pig",
    "minecraft:cow",
    "minecraft:sheep",
    "minecraft:villager",
    "minecraft:witch",
    "minecraft:pillager",
];
const PROJECTILES: &[&str] = &[
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
    "minecraft:snowball",
    "minecraft:experience_bottle",
    "minecraft:egg",
];
const ORDNANCE: &[&str] = &[
    "minecraft:fireball",
    "minecraft:small_fireball",
    "minecraft:wind_charge",
    "minecraft:breeze_wind_charge",
    "minecraft:dragon_fireball",
    "minecraft:wither_skull",
];
const PLAYERS: &[&str] = &[
    "minecraft:player",
    "minecraft:player",
    "minecraft:player",
    "minecraft:mannequin",
];
const MISC: &[&str] = &[
    "minecraft:tnt",
    "minecraft:falling_block",
    "minecraft:minecart",
    "minecraft:oak_boat",
];
const DISPLAYS: &[&str] = &[
    "minecraft:text_display",
    "minecraft:item_display",
    "minecraft:block_display",
    "minecraft:armor_stand",
];
const DISPLAY_MISC: &[&str] = &[
    "minecraft:item_frame",
    "minecraft:painting",
    "minecraft:end_crystal",
    "minecraft:area_effect_cloud",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Pairing,
    Still,
    Moving,
    Metadata,
    Attributes,
    Equipment,
    Mixed,
}

impl Phase {
    const ALL: [Phase; 7] = [
        Phase::Pairing,
        Phase::Still,
        Phase::Moving,
        Phase::Metadata,
        Phase::Attributes,
        Phase::Equipment,
        Phase::Mixed,
    ];

    fn name(self) -> &'static str {
        match self {
            Phase::Pairing => "pairing",
            Phase::Still => "still",
            Phase::Moving => "moving",
            Phase::Metadata => "metadata",
            Phase::Attributes => "attributes",
            Phase::Equipment => "equipment",
            Phase::Mixed => "mixed",
        }
    }
}

/// Registry ids for the fixture kinds, the `kind` closure's answers: the
/// pinned 26.3 ids where `pinned_ids::entity_type` defines one, so the
/// AddEntity kind field measures the bytes a real client is sent. That
/// module holds only the types the protocol adapter needs (123 of them);
/// the remaining fixture kinds — the fireball-ordnance, display and item
/// kinds whose encode paths this bench exists to cover — have no pinned
/// constant, and production resolves them from the `SyncData` entity-type
/// registry, which needs prepared resources this resource-free bench does
/// not load. Those keep distinct synthetic ids above the pinned range.
fn kind_id(kind: &str) -> i32 {
    use horizon_protocol::adapter::pinned_ids::entity_type as pinned;
    match kind {
        "minecraft:zombie" => pinned::ZOMBIE,
        "minecraft:skeleton" => pinned::SKELETON,
        "minecraft:creeper" => pinned::CREEPER,
        "minecraft:spider" => pinned::SPIDER,
        "minecraft:pig" => pinned::PIG,
        "minecraft:cow" => pinned::COW,
        "minecraft:sheep" => pinned::SHEEP,
        "minecraft:villager" => pinned::VILLAGER,
        "minecraft:witch" => pinned::WITCH,
        "minecraft:pillager" => pinned::PILLAGER,
        "minecraft:arrow" => pinned::ARROW,
        "minecraft:spectral_arrow" => pinned::SPECTRAL_ARROW,
        "minecraft:trident" => pinned::TRIDENT,
        "minecraft:player" => pinned::PLAYER,
        "minecraft:mannequin" => pinned::MANNEQUIN,
        "minecraft:falling_block" => pinned::FALLING_BLOCK,
        "minecraft:minecart" => pinned::MINECART,
        "minecraft:oak_boat" => pinned::OAK_BOAT,
        "minecraft:armor_stand" => pinned::ARMOR_STAND,
        "minecraft:item_frame" => pinned::ITEM_FRAME,
        "minecraft:painting" => pinned::PAINTING,
        "minecraft:area_effect_cloud" => pinned::AREA_EFFECT_CLOUD,
        // No pinned constant: synthetic ids (see above).
        "minecraft:snowball" => 1000,
        "minecraft:experience_bottle" => 1001,
        "minecraft:egg" => 1002,
        "minecraft:fireball" => 1003,
        "minecraft:small_fireball" => 1004,
        "minecraft:wind_charge" => 1005,
        "minecraft:breeze_wind_charge" => 1006,
        "minecraft:dragon_fireball" => 1007,
        "minecraft:wither_skull" => 1008,
        "minecraft:tnt" => 1009,
        "minecraft:text_display" => 1010,
        "minecraft:item_display" => 1011,
        "minecraft:block_display" => 1012,
        "minecraft:end_crystal" => 1013,
        "minecraft:item" => 1014,
        other => {
            // Unreached for the fixture kinds; a stable bucket for any other.
            let mut h = 0i32;
            for b in other.bytes() {
                h = h.wrapping_mul(31).wrapping_add(i32::from(b));
            }
            9000 + h.rem_euclid(500)
        }
    }
}

fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x
}

fn uuid_for(j: usize) -> u128 {
    let hi = mix(SEED ^ (j as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xa5a5_0001);
    let lo = mix(SEED ^ (j as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f) ^ 0x5a5a_0002);
    ((hi as u128) << 64) | lo as u128
}

fn is_living(kind: &str) -> bool {
    matches!(kind, "minecraft:player" | "minecraft:mannequin") || LIVING.contains(&kind)
}

fn is_humanoid(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:zombie"
            | "minecraft:skeleton"
            | "minecraft:witch"
            | "minecraft:pillager"
            | "minecraft:player"
            | "minecraft:mannequin"
            | "minecraft:armor_stand"
    )
}

fn is_projectile(kind: &str) -> bool {
    PROJECTILES.contains(&kind) || ORDNANCE.contains(&kind)
}

fn stack_for(j: usize, s: usize) -> Stack {
    let mut stack = Stack::new(1 + ((j * 7 + s * 3) % 60) as i32, 1 + ((s + j) % 4) as i32);
    if (j + s).is_multiple_of(2) {
        stack.added.push((
            component::DAMAGE,
            Component::Int(((s * 13 + j) % 97) as i32),
        ));
    }
    stack
}

fn text_component(text: &str) -> Tag {
    Tag::compound([("text", Tag::String(text.into()))])
}

fn meta_for(kind: &str, j: usize, position: [f64; 3]) -> Vec<(u8, i32, Value)> {
    let mut flags: i8 = 0;
    if j.is_multiple_of(7) {
        flags |= 0x01; // on fire
    }
    if j.is_multiple_of(11) {
        flags |= 0x02; // sneaking
    }
    if j.is_multiple_of(13) {
        flags |= 0x08; // sprinting
    }
    if kind == "minecraft:player" && j.is_multiple_of(17) {
        flags |= -128; // fall flying (bit 7)
    }
    let mut meta = vec![
        (0, serializer::BYTE, Value::Byte(flags)),
        (1, serializer::INT, Value::Int(300 - (j % 300) as i32)),
        (6, serializer::POSE, Value::Id((j % 6) as i32)),
    ];
    if is_living(kind) {
        meta.push((9, serializer::FLOAT, Value::Float(1.0 + (j % 20) as f32)));
        meta.push((10, serializer::INT, Value::Int((j % 5) as i32)));
        if j.is_multiple_of(3) {
            meta.push((11, serializer::BOOLEAN, Value::Bool(j.is_multiple_of(2))));
        }
    }
    if j.is_multiple_of(9) && is_living(kind) {
        meta.push((
            2,
            serializer::COMPONENT,
            Value::Text(text_component(&format!("bench-{j}"))),
        ));
        meta.push((3, serializer::BOOLEAN, Value::Bool(true)));
    }
    if j.is_multiple_of(15) {
        meta.push((4, serializer::BOOLEAN, Value::Bool(j.is_multiple_of(4))));
    }
    if j.is_multiple_of(19) {
        meta.push((17, serializer::LONG, Value::Long((j as i64) * 1000 + 17)));
    }
    match kind {
        "minecraft:villager" => meta.push((
            16,
            serializer::VILLAGER_DATA,
            Value::Ids(vec![(j % 7) as i32, (j % 6) as i32, 1 + (j % 5) as i32]),
        )),
        "minecraft:item" => meta.push((
            8,
            serializer::ITEM_STACK,
            Value::Item(Some(stack_for(j, 0))),
        )),
        "minecraft:item_frame" => {
            meta.push((
                9,
                serializer::ITEM_STACK,
                Value::Item(Some(stack_for(j, 1))),
            ));
            meta.push((10, serializer::INT, Value::Int((j % 8) as i32)));
        }
        "minecraft:painting" => meta.push((
            8,
            serializer::PAINTING_VARIANT,
            Value::Id(1 + (j % 10) as i32),
        )),
        "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:trident" => {
            meta.push((8, serializer::BYTE, Value::Byte((j % 2) as i8)));
        }
        "minecraft:armor_stand" => meta.push((
            15,
            serializer::ROTATIONS,
            Value::Floats(vec![
                (j % 360) as f32 * 0.5,
                (j % 90) as f32 * 0.25,
                (j % 45) as f32 * -0.5,
            ]),
        )),
        "minecraft:text_display" => meta.push((
            23,
            serializer::COMPONENT,
            Value::Text(text_component(&format!("display-{j}"))),
        )),
        "minecraft:item_display" => {
            meta.push((
                23,
                serializer::ITEM_STACK,
                Value::Item(Some(stack_for(j, 2))),
            ));
        }
        "minecraft:area_effect_cloud" => {
            meta.push((7, serializer::INT, Value::Int(600 - (j % 600) as i32)));
            meta.push((
                8,
                serializer::PARTICLES,
                Value::Particles(vec![
                    Particle {
                        id: 21,
                        data: Some(ParticleData::ColorScale(
                            (0xff00_0000u32 as i32) | (((j % 251) as i32) << 8),
                            1.0 + (j % 5) as f32 * 0.25,
                        )),
                    },
                    Particle { id: 0, data: None },
                ]),
            ));
        }
        "minecraft:falling_block" => meta.push((
            9,
            serializer::BLOCK_POS,
            Value::Pos([
                position[0].floor() as i32,
                position[1].floor() as i32,
                position[2].floor() as i32,
            ]),
        )),
        "minecraft:player" => {
            meta.push((
                19,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id((j % 3) as i32),
            ));
            meta.push((
                21,
                serializer::OPTIONAL_BLOCK_POS,
                Value::OptPos((j.is_multiple_of(4)).then_some([j as i32, 64, -(j as i32)])),
            ));
        }
        "minecraft:mannequin" => meta.push((
            21,
            serializer::RESOLVABLE_PROFILE,
            Value::Profile(horizon_protocol::entity_data::Profile {
                name: Some(format!("bench-{j}")),
                uuid: Some(uuid_for(j)),
                slim: Some(j.is_multiple_of(2)),
                ..Default::default()
            }),
        )),
        kind if is_projectile(kind) && j.is_multiple_of(5) => meta.push((
            14,
            serializer::OPTIONAL_BLOCK_POS,
            Value::OptPos(Some([(j % 31) as i32, 64, -((j % 29) as i32)])),
        )),
        _ => {}
    }
    meta
}

fn attributes_for(kind: &str, j: usize) -> Vec<AttributeSnapshot> {
    if !is_living(kind) {
        return Vec::new();
    }
    let count = 2 + j % 3;
    (0..count)
        .map(|k| AttributeSnapshot {
            attribute: (j % 5 + k) as i32,
            base: 1.0 + ((j + k) % 7) as f64 * 0.25,
            modifiers: if k.is_multiple_of(2) {
                vec![AttributeModifier {
                    id: format!("minecraft:bench_{k}"),
                    amount: 0.05 * ((j % 5) + 1) as f64,
                    operation: (k % 3) as i32,
                }]
            } else {
                Vec::new()
            },
        })
        .collect()
}

fn equipment_for(kind: &str, j: usize) -> Vec<(u8, Option<Stack>)> {
    if !is_humanoid(kind) {
        return Vec::new();
    }
    vec![
        (0, Some(stack_for(j, 5))),
        (1, (j.is_multiple_of(3)).then(|| stack_for(j + 1, 6))),
        (2, Some(stack_for(j + 2, 7))),
        (5, (j.is_multiple_of(2)).then(|| stack_for(j + 3, 8))),
    ]
}

fn kind_for(j: usize) -> &'static str {
    let slot = j % 10;
    let round = j / 10;
    match slot {
        0 => LIVING[round % LIVING.len()],
        1 => LIVING[(round + 3) % LIVING.len()],
        2 => LIVING[(round + 6) % LIVING.len()],
        3 => "minecraft:item",
        4 => MISC[(round + j) % MISC.len()],
        5 => PLAYERS[round % PLAYERS.len()],
        6 => PROJECTILES[(round + j) % PROJECTILES.len()],
        7 => ORDNANCE[(round + j) % ORDNANCE.len()],
        8 => DISPLAYS[(round + j) % DISPLAYS.len()],
        _ => DISPLAY_MISC[(round + j) % DISPLAY_MISC.len()],
    }
}

fn position_for(kind: &str, j: usize) -> [f64; 3] {
    let frac_x = ((j.wrapping_mul(37) % 13) as f64) / 13.0 - 0.5;
    let frac_z = ((j.wrapping_mul(53) % 11) as f64) / 11.0 - 0.5;
    if is_projectile(kind) {
        // Short tracking ranges (four chunks): keep these near the viewer.
        let cell = j / 10;
        let x = ((cell % 9) as f64 - 4.0) * 3.0 + frac_x;
        let z = (((cell / 9) % 9) as f64 - 4.0) * 3.0 + frac_z;
        [x, 64.0 + (j % 3) as f64, z]
    } else {
        let gx = (j % 48) as f64 - 24.0;
        let gz = ((j / 48) % 48) as f64 - 24.0;
        let gy = match kind {
            "minecraft:area_effect_cloud" | "minecraft:end_crystal" => 66.0,
            "minecraft:text_display" | "minecraft:item_display" | "minecraft:block_display" => 65.0,
            _ => 64.0,
        };
        [gx * 3.0 + frac_x, gy, gz * 3.0 + frac_z]
    }
}

struct Base {
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    head_yaw: f32,
}

struct Scene {
    level: Entities,
    entities: Vec<EntityState>,
    bases: Vec<Base>,
    kind_ids: HashMap<&'static str, i32>,
    tracker: Tracker,
    out: Vec<Body>,
    chunks: FxHashSet<(i32, i32)>,
}

fn build_scene(tracked: usize) -> Scene {
    let mut entities = Vec::with_capacity(tracked + 1);
    let mut bases = Vec::with_capacity(tracked + 1);
    // The viewer: its own player entity, never tracked by itself.
    entities.push(EntityState {
        id: VIEWER_ID,
        uuid: uuid_for(0),
        kind: "minecraft:player".into(),
        position: [0.0, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 0.0,
        on_ground: true,
        meta: meta_for("minecraft:player", 0, [0.0, 64.0, 0.0]),
        attributes: attributes_for("minecraft:player", 0),
        stepped: true,
        ..EntityState::default()
    });
    bases.push(Base {
        position: [0.0, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 0.0,
    });
    for j in 0..tracked {
        let kind = kind_for(j);
        let position = position_for(kind, j);
        let yaw = (j % 72) as f32 * 5.0;
        let pitch = ((j % 13) as f32 - 6.0) * 3.0;
        let head_yaw = yaw + ((j % 7) as f32 - 3.0) * 4.0;
        let velocity = if is_projectile(kind) {
            [
                ((j % 5) as f64 - 2.0) * 0.07,
                0.05 + (j % 3) as f64 * 0.02,
                ((j % 7) as f64 - 3.0) * 0.05,
            ]
        } else {
            [0.0, 0.0, 0.0]
        };
        let meta = meta_for(kind, j, position);
        entities.push(EntityState {
            id: VIEWER_ID + 1 + j as i32,
            uuid: uuid_for(j + 1),
            kind: kind.into(),
            position,
            yaw,
            pitch,
            head_yaw,
            on_ground: j % 9 != 0,
            velocity,
            acceleration_power: ORDNANCE.contains(&kind).then_some(0.1),
            data: match kind {
                "minecraft:item_frame" => (j % 6) as i32,
                "minecraft:painting" => (j % 26) as i32,
                "minecraft:falling_block" => 100 + (j % 50) as i32,
                _ => 0,
            },
            meta,
            defaults: vec![(6, serializer::POSE, Value::Id(0))],
            equipment: equipment_for(kind, j),
            attributes: attributes_for(kind, j),
            precise: matches!(kind, "minecraft:tnt" | "minecraft:falling_block"),
            stepped: is_living(kind),
            leash: (j.is_multiple_of(23) && matches!(kind, "minecraft:wolf" | "minecraft:cow"))
                .then_some(VIEWER_ID),
            ..EntityState::default()
        });
        bases.push(Base {
            position,
            yaw,
            pitch,
            head_yaw,
        });
    }
    let mut kind_ids = HashMap::new();
    for kind in ["minecraft:player", "minecraft:item", "minecraft:mannequin"]
        .into_iter()
        .chain(LIVING.iter().copied())
        .chain(PROJECTILES.iter().copied())
        .chain(ORDNANCE.iter().copied())
        .chain(MISC.iter().copied())
        .chain(DISPLAYS.iter().copied())
        .chain(DISPLAY_MISC.iter().copied())
    {
        kind_ids.insert(kind, kind_id(kind));
    }
    Scene {
        level: Entities::default(),
        entities,
        bases,
        kind_ids,
        tracker: Tracker::default(),
        out: Vec::new(),
        chunks: (-10..=10)
            .flat_map(|x| (-10..=10).map(move |z| (x, z)))
            .collect(),
    }
}

impl Scene {
    /// One timed `Entities::tick`; refs and the viewer are built before the
    /// timer starts, as the hub builds them outside its tracking pass.
    fn tick_timed(&mut self) -> std::time::Duration {
        self.out.clear();
        let refs: Vec<&EntityState> = self.entities.iter().collect();
        let viewer_position = self.entities[0].position;
        let mut viewers = [Viewer {
            entity_id: VIEWER_ID,
            spectator: false,
            permission: 0,
            horizon: true,
            head_sync: false,
            general_entity: false,
            moved: false,
            position: viewer_position,
            view_distance: VIEW_DISTANCE,
            chunks: &self.chunks,
            sources: None,
            tracker: &mut self.tracker,
            out: &mut self.out,
            gone: None,
        }];
        let riding = Riding::default();
        let kind_ids = &self.kind_ids;
        let start = Instant::now();
        self.level.tick(&refs, &riding, &mut viewers, |kind| {
            kind_ids.get(kind).copied()
        });
        black_box(&self.out[..]);
        start.elapsed()
    }

    fn tick_untimed(&mut self) {
        self.tick_timed();
    }

    /// Hashes and counts this tick's wire packets, then drains the track
    /// events the hub would take. Outside every timed region.
    fn absorb(&mut self, hasher: &mut Sha256, packets: &mut u64, bytes: &mut u64) {
        for body in &self.out {
            for packet in body.packets() {
                hasher.update((packet.len() as u64).to_le_bytes());
                hasher.update(packet);
                *packets += 1;
                *bytes += packet.len() as u64;
            }
        }
        drop(self.tracker.take_events());
    }
}

fn mutate_moving(scene: &mut Scene, s: u64) {
    let tt = s % 32;
    let dist = if tt < 16 { tt as f64 } else { (32 - tt) as f64 } * 0.0625;
    let speed = if tt < 16 { 0.13 } else { -0.13 };
    let dirs = [
        (1.0, 0.0),
        (0.0, 1.0),
        (-1.0, 0.0),
        (0.0, -1.0),
        (
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ),
        (
            -std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ),
    ];
    for (idx, e) in scene.entities.iter_mut().enumerate().skip(1) {
        let (dx, dz) = dirs[idx % dirs.len()];
        let base = &scene.bases[idx];
        e.position = [
            base.position[0] + dx * dist,
            base.position[1],
            base.position[2] + dz * dist,
        ];
        e.yaw = base.yaw + (s % 24) as f32 * 1.5;
        e.head_yaw = base.head_yaw + (s % 12) as f32 * 2.0;
        e.pitch = base.pitch + ((s % 8) as f32 - 4.0) * 0.5;
        if is_projectile(&e.kind) {
            e.velocity = [dx * speed, e.velocity[1], dz * speed];
        }
        if idx.is_multiple_of(7) {
            e.on_ground = (s / 8).is_multiple_of(2);
        }
        e.sync_position = e.stepped && idx.is_multiple_of(11) && s.is_multiple_of(4);
    }
}

fn mutate_metadata(scene: &mut Scene, s: u64) {
    for (idx, e) in scene.entities.iter_mut().enumerate().skip(1) {
        let base_pos = scene.bases[idx].position;
        for (_, _, value) in &mut e.meta {
            match value {
                Value::Byte(b) => *b = ((s + idx as u64) % 256) as u8 as i8,
                Value::Int(v) => *v = ((idx as u64 * 31 + s * 17) % 10007) as i32,
                Value::Long(v) => *v = (idx as i64) * 1000 + (s as i64) * 7919,
                Value::Float(v) => *v = (s % 20) as f32 + (idx % 7) as f32 * 0.5,
                Value::String(v) => *v = format!("bench-{}", s % 9),
                Value::Text(v) => *v = text_component(&format!("bench-{}-{}", s % 9, idx % 5)),
                Value::OptText(v) => {
                    *v = Some(text_component(&format!("bench-{}", s % 7)));
                }
                Value::Item(v) => {
                    *v = if s % 5 == 4 && idx.is_multiple_of(3) {
                        None
                    } else {
                        Some(stack_for(idx, (s % 11) as usize))
                    };
                }
                Value::Bool(v) => *v = (s as usize + idx).is_multiple_of(2),
                Value::Floats(v) => {
                    for (k, f) in v.iter_mut().enumerate() {
                        *f = ((s % 16) as f32) * 0.125 + k as f32;
                    }
                }
                Value::Pos(v) => {
                    *v = [
                        base_pos[0].floor() as i32 + (s % 4) as i32,
                        base_pos[1].floor() as i32 + (s % 3) as i32,
                        base_pos[2].floor() as i32 - (s % 5) as i32,
                    ];
                }
                Value::OptPos(v) => {
                    *v = if s.is_multiple_of(2) {
                        Some([idx as i32, 64 + (s % 8) as i32, -(idx as i32)])
                    } else {
                        None
                    };
                }
                Value::OptUuid(v) => *v = Some(uuid_for(idx + (s as usize) * 131)),
                Value::OptGlobalPos(_) => {}
                Value::Id(v) => *v = ((s + idx as u64) % 6) as i32,
                Value::Ids(v) => {
                    for (k, id) in v.iter_mut().enumerate() {
                        *id = ((s as usize + idx + k) % 7) as i32;
                    }
                }
                Value::Particle(p) => mutate_particle(p, s),
                Value::Particles(list) => {
                    for p in list.iter_mut() {
                        mutate_particle(p, s);
                    }
                }
                Value::Profile(p) => {
                    p.name = Some(format!("bench-{}", s % 5));
                    p.slim = Some(s.is_multiple_of(2));
                }
                Value::VillagerType(v) => {
                    *v = Some(format!("bench:villager_{}", s % 5).into());
                }
            }
        }
    }
}

fn mutate_particle(p: &mut Particle, s: u64) {
    // The id stays fixed: each particle type's payload shape is the one its
    // id declares on the wire, so only the payload values change per tick.
    if let Some(data) = &mut p.data {
        match data {
            ParticleData::ColorScale(c, f) => {
                *c = (*c).wrapping_add((s % 7) as i32);
                *f = 1.0 + (s % 8) as f32 * 0.125;
            }
            ParticleData::Scalar(f) => *f = (s % 10) as f32 * 0.25,
            ParticleData::Color(c) | ParticleData::Geyser(c) => *c += (s % 5) as i32,
            ParticleData::State(v) | ParticleData::Delay(v) => *v += (s % 3) as i32,
            _ => {}
        }
    }
}

fn mutate_attributes(scene: &mut Scene, s: u64) {
    for (idx, e) in scene.entities.iter_mut().enumerate().skip(1) {
        for (k, attr) in e.attributes.iter_mut().enumerate() {
            attr.base = 1.0 + ((idx + k) % 7) as f64 * 0.25 + (s % 8) as f64 * 0.01;
            for m in &mut attr.modifiers {
                m.amount = ((s % 6) as f64) * 0.05 + (k as f64) * 0.1;
                m.operation = ((s as usize + k) % 3) as i32;
            }
        }
    }
}

fn mutate_equipment(scene: &mut Scene, s: u64) {
    for (idx, e) in scene.entities.iter_mut().enumerate().skip(1) {
        for (slot, stack) in &mut e.equipment {
            if (idx + *slot as usize).is_multiple_of(5) && s % 4 == 3 {
                *stack = None;
            } else {
                *stack = Some(stack_for(idx + *slot as usize * 3, (s % 13) as usize));
            }
        }
    }
}

fn apply_phase(scene: &mut Scene, phase: Phase, s: u64) {
    match phase {
        Phase::Pairing | Phase::Still => {}
        Phase::Moving => mutate_moving(scene, s),
        Phase::Metadata => mutate_metadata(scene, s),
        Phase::Attributes => mutate_attributes(scene, s),
        Phase::Equipment => mutate_equipment(scene, s),
        Phase::Mixed => {
            mutate_moving(scene, s);
            mutate_metadata(scene, s);
            mutate_attributes(scene, s);
            mutate_equipment(scene, s);
        }
    }
}

struct Repeat {
    ns_per_tick: f64,
    packets_per_tick: f64,
    bytes_per_tick: f64,
    sha256: String,
}

fn run_repeat(
    phase: Phase,
    tracked: usize,
    measured_ticks: usize,
    warmup_mutations: usize,
) -> Repeat {
    let mut scene = build_scene(tracked);
    let mut hasher = Sha256::new();
    let (mut packets, mut bytes) = (0u64, 0u64);
    if phase == Phase::Pairing {
        // `measured_ticks` pairing ticks over that many fresh scenes: one
        // pairing tick at 128 entities is a tenth of a millisecond, too
        // small for a single-tick sample; the mean over scenes is the
        // per-tick figure and the hash covers every scene's packets.
        let scenes = measured_ticks.max(1);
        let mut total_ns = 0f64;
        for a in 0..scenes {
            if a > 0 {
                scene = build_scene(tracked);
            }
            let elapsed = scene.tick_timed();
            total_ns += elapsed.as_secs_f64() * 1e9;
            scene.absorb(&mut hasher, &mut packets, &mut bytes);
        }
        let n = scenes as f64;
        return Repeat {
            ns_per_tick: total_ns / n,
            packets_per_tick: packets as f64 / n,
            bytes_per_tick: bytes as f64 / n,
            sha256: format!("{:x}", hasher.finalize()),
        };
    }
    // Pairing tick plus its first update, untimed, settle both paths.
    for _ in 0..2 {
        scene.tick_untimed();
        let mut sink = Sha256::new();
        let (mut p, mut b) = (0u64, 0u64);
        scene.absorb(&mut sink, &mut p, &mut b);
    }
    for s in 0..warmup_mutations as u64 {
        apply_phase(&mut scene, phase, s);
        scene.tick_untimed();
        let mut sink = Sha256::new();
        let (mut p, mut b) = (0u64, 0u64);
        scene.absorb(&mut sink, &mut p, &mut b);
    }
    let mut total_ns = 0f64;
    for t in 0..measured_ticks {
        apply_phase(&mut scene, phase, warmup_mutations as u64 + t as u64);
        let elapsed = scene.tick_timed();
        total_ns += elapsed.as_secs_f64() * 1e9;
        scene.absorb(&mut hasher, &mut packets, &mut bytes);
    }
    let ticks = measured_ticks as f64;
    Repeat {
        ns_per_tick: total_ns / ticks,
        packets_per_tick: packets as f64 / ticks,
        bytes_per_tick: bytes as f64 / ticks,
        sha256: format!("{:x}", hasher.finalize()),
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

/// Samples, median and MAD, the palette_bench report shape.
fn stats(samples: &[f64]) -> Json {
    assert!(
        !samples.is_empty(),
        "benchmark must record at least one sample"
    );
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

const USAGE: &str = "usage: lan_entity_bench [--json] [--repeats N] [--ticks N] \
                     [--entities N[,N...]]... [--small]\n\
                     defaults: entities 128,2048; repeats 7; ticks 64 \
                     (pairing 8 ticks/repeat, one per fresh scene)\n\
                     --small: entities 128, repeats 1, ticks 4 \
                     (pairing 8 ticks/repeat, one per fresh scene), for callgrind";

fn parse_entities(text: &str) -> Result<Vec<usize>, Box<dyn Error>> {
    let mut out = Vec::new();
    for part in text.split(',') {
        let n: usize = part.parse()?;
        if n == 0 {
            return Err(format!("--entities must be positive, got {text}").into());
        }
        out.push(n);
    }
    Ok(out)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut json = false;
    let mut small = false;
    let mut repeats = 7usize;
    let mut repeats_explicit = false;
    let mut measured_ticks = 64usize;
    let mut ticks_explicit = false;
    let mut entities: Option<Vec<usize>> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--json" => json = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .filter(|&n| n > 0)
                    .ok_or("--repeats requires a positive integer")?;
                repeats_explicit = true;
            }
            "--ticks" => {
                measured_ticks = args
                    .next()
                    .and_then(|a| a.parse().ok())
                    .filter(|&n| n > 0)
                    .ok_or("--ticks requires a positive integer")?;
                ticks_explicit = true;
            }
            "--entities" => {
                let text = args.next().ok_or("--entities requires a count")?;
                entities
                    .get_or_insert_with(Vec::new)
                    .extend(parse_entities(&text)?);
            }
            _ if let Some(v) = arg.strip_prefix("--repeats=") => {
                repeats = v
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or("--repeats requires a positive integer")?;
                repeats_explicit = true;
            }
            _ if let Some(v) = arg.strip_prefix("--ticks=") => {
                measured_ticks = v
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or("--ticks requires a positive integer")?;
                ticks_explicit = true;
            }
            _ if let Some(v) = arg.strip_prefix("--entities=") => {
                entities
                    .get_or_insert_with(Vec::new)
                    .extend(parse_entities(v)?);
            }
            _ => return Err(format!("unknown argument {arg}\n{USAGE}").into()),
        }
    }
    if small {
        if !repeats_explicit {
            repeats = 1;
        }
        if entities.is_none() {
            entities = Some(vec![128]);
        }
        if !ticks_explicit {
            measured_ticks = 4;
        }
    }
    let entities = entities.unwrap_or_else(|| vec![128, 2048]);
    let warmup_mutations = 2usize;

    let mut baselines = Vec::new();
    for &tracked in &entities {
        for phase in Phase::ALL {
            let ticks = if phase == Phase::Pairing {
                1
            } else {
                measured_ticks
            };
            let warmup = if phase == Phase::Pairing {
                0
            } else {
                warmup_mutations
            };
            // Pairing ticks are one per fresh scene (see run_repeat).
            let scenes_or_ticks = if phase == Phase::Pairing { 8 } else { ticks };
            // One discarded repeat per phase: allocator arenas, thread pools
            // and code pages are warm before the measured repeats.
            drop(run_repeat(phase, tracked, scenes_or_ticks, warmup));
            let mut samples = Vec::with_capacity(repeats);
            let mut packet_samples = Vec::with_capacity(repeats);
            let mut byte_samples = Vec::with_capacity(repeats);
            let mut hash: Option<String> = None;
            for _ in 0..repeats {
                let r = run_repeat(phase, tracked, scenes_or_ticks, warmup);
                if phase != Phase::Still && r.packets_per_tick <= 0.0 {
                    return Err(format!(
                        "phase {} with {tracked} tracked entities produced no packets; \
                         the encode path was not exercised",
                        phase.name()
                    )
                    .into());
                }
                if let Some(expected) = &hash {
                    if expected != &r.sha256 {
                        return Err(format!(
                            "wire-byte hash mismatch for entities={tracked} phase={} \
                             across repeats: {expected} != {}",
                            phase.name(),
                            r.sha256
                        )
                        .into());
                    }
                } else {
                    hash = Some(r.sha256.clone());
                }
                samples.push(r.ns_per_tick);
                packet_samples.push(r.packets_per_tick);
                byte_samples.push(r.bytes_per_tick);
            }
            // Pairing's sample is `scenes_or_ticks` single pairing ticks,
            // one per fresh scene; report that count, labelled as such.
            let mut row = json!({
                "entities": tracked,
                "viewers": 1,
                "phase": phase.name(),
                "ticks_per_repeat": scenes_or_ticks,
                "warmup_ticks": warmup + if phase == Phase::Pairing { 0 } else { 2 },
                "ns_per_tick": stats(&samples),
                "packets_per_tick": stats(&packet_samples),
                "wire_bytes_per_tick": stats(&byte_samples),
                "sha256": hash.expect("at least one repeat"),
            });
            if phase == Phase::Pairing {
                row["ticks_per_scene"] = json!(1);
                row["scenes_per_repeat"] = json!(scenes_or_ticks);
            }
            baselines.push(row);
        }
    }

    if json {
        println!(
            "{}",
            json!({
                "benchmark": "lan_entity",
                "seed": SEED,
                "unit": "ns/tick",
                "small": small,
                "repeats": repeats,
                "baselines": baselines,
            })
        );
    } else {
        println!(
            "LAN tracked-entity encode (ns/tick; {repeats} repeats, {} measured ticks/repeat, pairing 8 ticks/repeat at 1 tick per scene)",
            measured_ticks
        );
        for row in &baselines {
            let s = &row["ns_per_tick"];
            println!(
                "entities={:>5} {:<11} median {:>10.1} ns/tick, MAD {:>8.1} ({:.2}%), \
                 packets/tick {:.1}, wire bytes/tick {:.0}, sha256 {}",
                row["entities"].as_u64().unwrap(),
                row["phase"].as_str().unwrap(),
                s["median"].as_f64().unwrap(),
                s["mad"].as_f64().unwrap(),
                s["mad_over_median"].as_f64().unwrap_or(0.0) * 100.0,
                row["packets_per_tick"]["median"].as_f64().unwrap(),
                row["wire_bytes_per_tick"]["median"].as_f64().unwrap(),
                &row["sha256"].as_str().unwrap()[..16],
            );
        }
    }
    Ok(())
}
