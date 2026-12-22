//! The anticheat's `ground` check on a claim that carries no new position (a status-only move): it
//! is not judged while the server has the player at rest, and judged like any other claim while the
//! server has the player falling, since accepting it would end the fall.
use super::pending_move_tests::{InboxItem, standing, turned, walking, with_input_context};
use super::*;
use horizon_core::geometry::{Axis, VoxelShape};
use horizon_core::nbt::Tag;
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    collision::CachedCollisionRegistry,
    registry::{BlockRegistry, BlockStateId},
};
use std::sync::Arc;

fn shape_tag(shape: &VoxelShape) -> Tag {
    let sizes = shape.sizes();
    let mut bits = Vec::new();
    for z in 0..sizes[2] {
        for y in 0..sizes[1] {
            for x in 0..sizes[0] {
                bits.push(u8::from(shape.is_full(x as i32, y as i32, z as i32)));
            }
        }
    }
    let (min, max) = shape.discrete_bounds();
    let mut fields = vec![
        ("occupied", Tag::ByteArray(bits)),
        ("cube", Tag::Byte(i8::from(shape.is_cube()))),
        (
            "cube_axes",
            Tag::Byte(
                shape
                    .cube_coordinate_axes()
                    .iter()
                    .enumerate()
                    .fold(0, |mask, (i, on)| mask | (i8::from(*on) << i)),
            ),
        ),
        ("discrete_min", Tag::IntArray(min.to_vec())),
        ("discrete_max", Tag::IntArray(max.to_vec())),
    ];
    for (axis, name) in [(Axis::X, "x"), (Axis::Y, "y"), (Axis::Z, "z")] {
        fields.push((
            name,
            Tag::LongArray(
                shape
                    .coordinates(axis)
                    .iter()
                    .map(|v| v.to_bits() as i64)
                    .collect(),
            ),
        ));
    }
    Tag::compound(fields)
}

/// A block registry of air alone, and its (empty) collision table.
pub(super) fn air_only() -> (BlockRegistry, Tag) {
    let states = vec![Tag::compound([("id", Tag::String("minecraft:air".into()))])];
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states.clone())),
        ("defaults", Tag::compound([("minecraft:air", Tag::Int(0))])),
    ]))
    .unwrap();
    let table = Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states)),
        ("shapes", Tag::List(vec![shape_tag(&VoxelShape::empty())])),
        ("cached_shapes", Tag::IntArray(vec![0])),
    ]);
    (registry, table)
}

/// A block registry of `blocks` with their properties, one state each (the first the default),
/// none with a shape.
fn shapeless(blocks: &[(&str, &[(&str, &str)])]) -> (BlockRegistry, Tag) {
    let states: Vec<_> = blocks
        .iter()
        .map(|&(id, properties)| {
            let mut state = vec![("id", Tag::String(id.into()))];
            if !properties.is_empty() {
                let properties = properties.iter().map(|&(k, v)| (k, Tag::String(v.into())));
                state.push(("properties", Tag::compound(properties)));
            }
            Tag::compound(state)
        })
        .collect();
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states.clone())),
        (
            "defaults",
            Tag::compound(
                blocks
                    .iter()
                    .enumerate()
                    .map(|(k, &(id, _))| (id, Tag::Int(k as i32))),
            ),
        ),
    ]))
    .unwrap();
    let table = Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states)),
        ("shapes", Tag::List(vec![shape_tag(&VoxelShape::empty())])),
        ("cached_shapes", Tag::IntArray(vec![0; blocks.len()])),
    ]);
    (registry, table)
}

/// A status-only move that claims the ground.
fn on_the_ground() -> S {
    S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 })
}

/// Guest 0 of `hub` sends `claims` after the packets already in its inbox, in a world of air around
/// `(0, 64, 0)`: the `ground` level it ends with.
fn claim_the_ground(hub: &mut Hub, claims: Vec<S>) -> f32 {
    claim_the_ground_in(hub, claims, &AROUND)
}

/// The chunks around `(0, 64, 0)`.
const AROUND: [(i32, i32); 4] = [(-1, -1), (-1, 0), (0, -1), (0, 0)];

/// `claim_the_ground` with only the chunks `held` in the server's world.
fn claim_the_ground_in(hub: &mut Hub, claims: Vec<S>, held: &[(i32, i32)]) -> f32 {
    claim_the_ground_over(hub, claims, held, &[])
}

/// `claim_the_ground_in` with water (state 1) at `water`.
fn claim_the_ground_over(
    hub: &mut Hub,
    claims: Vec<S>,
    held: &[(i32, i32)],
    water: &[[i32; 3]],
) -> f32 {
    let (registry, table) = if water.is_empty() {
        air_only()
    } else {
        shapeless(&[
            ("minecraft:air", &[]),
            ("minecraft:water", &[("level", "0")]),
        ])
    };
    let cached = CachedCollisionRegistry::from_nbt(&table, &registry).unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let mut world = World::new(BlockStateId(0), 0);
    for &(x, z) in held {
        world
            .chunks
            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
    }
    for &[x, y, z] in water {
        world.set(x, y, z, BlockStateId(1)).unwrap();
    }
    hub.guests.update(0, |g| {
        g.inbox
            .extend(claims.into_iter().map(InboxItem::uncredited))
    });
    let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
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
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: Some(&collision),
        border: &border,
        streaming: None,
    };
    let _ = hub.drain_packets(&mut ctx);
    let Some(anticheat) = hub.anticheat.as_deref() else {
        return 0.0;
    };
    hub.guests[0].anticheat.vl_at(
        &anticheat.config,
        horizon_anticheat::Check::Ground,
        anticheat.now_ms(hub.ticks),
    )
}

/// The anticheat's defaults, writing no log and no strikes file.
fn quiet() -> horizon_anticheat::Config {
    let mut c = horizon_anticheat::Config {
        log: String::new(),
        ..horizon_anticheat::Config::default()
    };
    c.ground.restrict = 1.0;
    c.ground.min_samples = 1;
    c
}

#[test]
fn a_ground_claim_without_a_position_is_judged_while_the_server_has_the_player_falling() {
    // In mid-air, half a block into a fall: the claim is flagged and dropped, the fall goes on.
    let fell = S::MovePlayerPos(play::MovePlayerPos {
        x: 0.0,
        y: 63.5,
        z: 0.0,
        flags: 0,
    });
    let mut hub = standing(false, vec![fell]);
    hub.set_anticheat(quiet());
    // The same claim again at the same spot, with a turn of the head or without: dropped, but
    // flagged only once.
    let claims = vec![on_the_ground(), turned(30.0), on_the_ground(), turned(60.0)];
    let level = claim_the_ground(&mut hub, claims);
    assert!(level > 0.9 && level <= 1.0, "flagged once: {level}");
    let g = &hub.guests[0];
    assert_eq!(g.position, [0.0, 63.5, 0.0]);
    assert!(!g.on_ground, "the claims were dropped");

    // Standing still where the server has the player at rest: on the ground, or not falling (a
    // move across): not judged.
    for (on_ground, inbox) in [(true, vec![]), (false, vec![walking(0.5)])] {
        let mut hub = standing(false, inbox);
        hub.guests.update(0, |g| g.on_ground = on_ground);
        hub.set_anticheat(quiet());
        let level = claim_the_ground(&mut hub, vec![on_the_ground()]);
        assert_eq!(level, 0.0, "on the ground: {on_ground}");
        assert!(hub.guests[0].on_ground, "the claim stands");
    }
}

/// Guest 0's packets so far, decoded.
fn sent(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<C> {
    rx.try_iter()
        .flat_map(|out| match out {
            crate::lan::Out::Packet(body) => vec![body],
            crate::lan::Out::Packets(bodies) => bodies,
            _ => Vec::new(),
        })
        .map(|body| {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            C::decode(reader.varint().unwrap(), reader.rest()).unwrap()
        })
        .collect()
}

/// The cells guest 0 was told about since the last call, in order.
fn corrected(rx: &std::sync::mpsc::Receiver<crate::lan::Out>) -> Vec<[i32; 3]> {
    sent(rx)
        .into_iter()
        .filter_map(|p| match p {
            C::BlockUpdate(u) => Some(u.pos),
            _ => None,
        })
        .collect()
}

/// `standing(false, inbox)` keeping guest 0's packets, placed with the chunks around it sent.
fn standing_heard(inbox: Vec<S>) -> (Hub, std::sync::mpsc::Receiver<crate::lan::Out>) {
    let (mut hub, rx) = hub_with_a_guest();
    hub.ticks = 10;
    hub.guests.update(0, |g| {
        g.load_timeout = 0;
        g.position = [0.0, 64.0, 0.0];
        g.first_good = g.position;
        g.yaw = 0.0;
        g.pitch = 0.0;
        g.last_reported = (g.position, [0.0, 0.0]);
        g.ticks = 1;
        g.placed = true;
        g.center = Some((0, 0));
        g.sent_chunks.extend(AROUND);
        g.inbox.extend(inbox.into_iter().map(InboxItem::uncredited));
    });
    (hub, rx)
}

/// The next tick, the hub's and the guest's: one position move each.
fn next_tick(hub: &mut Hub, ticks: u64) {
    hub.ticks += ticks;
    hub.guests.update(0, |g| {
        g.ticks += ticks;
        g.position_this_tick = false;
    });
}

fn moved_to(x: f64, y: f64, flags: u8) -> S {
    S::MovePlayerPos(play::MovePlayerPos {
        x,
        y,
        z: 0.0,
        flags,
    })
}

fn to(y: f64, flags: u8) -> S {
    moved_to(0.0, y, flags)
}

/// A block placed on the top of `(0, 61, 0)`, at `(0, 62, 0)`: one the server may refuse, which
/// would leave its client standing on a block only it has at `(0, 63, 0)`.
fn placed() -> S {
    S::UseItemOn(play::UseItemOn {
        hand: 0,
        pos: [0, 61, 0],
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        inside: false,
        world_border: false,
        sequence: 1,
    })
}

/// The cells under a player at `(0, y, 0)` and the layer below them.
fn under(y: i32) -> Vec<[i32; 3]> {
    [y, y - 1]
        .into_iter()
        .flat_map(|y| [[-1, y, -1], [0, y, -1], [-1, y, 0], [0, y, 0]])
        .collect()
}

#[test]
fn a_refused_ground_claim_is_told_the_blocks_under_the_claimed_spot() {
    // A client on a block the server doesn't have (a ghost block it placed): its claim is dropped,
    // and it is told at once what is under the spot it claimed, not where the server had it before.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), placed()]);
    hub.set_anticheat(quiet());
    assert_eq!(
        claim_the_ground(&mut hub, Vec::new()),
        0.0,
        "the fall itself"
    );
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    let level = claim_the_ground(&mut hub, vec![to(63.0, 1)]);
    assert_eq!(hub.guests[0].position, [0.0, 63.0, 0.0]);
    assert!(level > 0.9, "flagged: {level}");
    assert!(!hub.guests[0].on_ground, "the claim was dropped");
    assert_eq!(corrected(&rx), under(62));

    // Until the blocks arrive the client stands on what it has, walking the floor it sees, and its
    // claims go on: dropped, not flagged, for the first second; new cells told, with those ahead
    // of the move, and not again from where it stands.
    next_tick(&mut hub, 1);
    let again = claim_the_ground(&mut hub, vec![moved_to(0.5, 63.0, 1)]);
    next_tick(&mut hub, 1);
    let still = claim_the_ground(&mut hub, vec![on_the_ground(), turned(30.0)]);
    assert!(
        again <= level && still <= level,
        "not flagged again: {level} {again} {still}"
    );
    assert!(!hub.guests[0].on_ground);
    let ahead: Vec<[i32; 3]> = [62, 61]
        .into_iter()
        .flat_map(|y| (0..=2).flat_map(move |x| [[x, y, -1], [x, y, 0]]))
        .collect();
    assert_eq!(corrected(&rx), ahead);

    // After that second, still claiming: the same repair, flagged.
    next_tick(&mut hub, 20);
    let after = claim_the_ground(&mut hub, vec![moved_to(0.6, 63.0, 1)]);
    assert!(after > still, "flagged again: {still} {after}");
}

#[test]
fn a_ground_claim_lower_every_tick_has_no_grace() {
    // A no-fall: the ground claimed on every tick of a fall. Its first refused claim is told the
    // blocks under it like any, but the next, lower, is no client waiting on a block it stands
    // on: flagged.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
    hub.set_anticheat(quiet());
    claim_the_ground(&mut hub, Vec::new());
    next_tick(&mut hub, 1);
    let first = claim_the_ground(&mut hub, vec![to(63.0, 1)]);
    next_tick(&mut hub, 1);
    let lower = claim_the_ground(&mut hub, vec![to(62.0, 1)]);
    assert!(lower > first, "flagged: {first} {lower}");
    assert_eq!(corrected(&rx).len(), 16, "both told");
}

#[test]
fn a_ground_claim_higher_on_cells_told_keeps_its_grace() {
    // A ghost slab, then the full block beside it: a step up on the cells already told. The step
    // is flagged, but the claims on at its height are not, within the repair's grace; a step down
    // on them moves nothing, and stays flagged.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), placed()]);
    hub.set_anticheat(quiet());
    hub.guests.update(0, |g| {
        g.sent_chunks = [(0, 0), (0, -1)].into_iter().collect()
    });
    claim_the_ground(&mut hub, Vec::new());
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    let slab = claim_the_ground(&mut hub, vec![to(62.5, 1)]);
    assert!(slab > 0.9, "refused: {slab}");
    assert_eq!(corrected(&rx).len(), 4, "the tracked cells told");
    next_tick(&mut hub, 1);
    let step = claim_the_ground(&mut hub, vec![moved_to(-0.1, 63.0, 1)]);
    next_tick(&mut hub, 1);
    let on = claim_the_ground(&mut hub, vec![moved_to(-0.2, 63.0, 1)]);
    assert!(step > slab && on <= step, "{slab} {step} {on}");
    next_tick(&mut hub, 1);
    let down = claim_the_ground(&mut hub, vec![moved_to(-0.3, 62.5, 1)]);
    next_tick(&mut hub, 1);
    let below = claim_the_ground(&mut hub, vec![moved_to(-0.4, 62.5, 1)]);
    assert!(down > on && below > down, "{on} {down} {below}");
    assert!(corrected(&rx).is_empty(), "nothing told again");
}

#[test]
fn a_floating_ground_claim_is_told_the_blocks_under_it() {
    // With the ground check off, a claim with nothing around the body stands, and the client is
    // told what is under it.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
    let mut config = quiet();
    config.ground.enabled = false;
    hub.set_anticheat(config);
    hub.guests.update(0, |g| g.loading = false);
    assert_eq!(claim_the_ground(&mut hub, Vec::new()), 0.0);
    let _ = sent(&rx);
    hub.ticks += 1;
    assert_eq!(claim_the_ground(&mut hub, vec![on_the_ground()]), 0.0);
    assert!(hub.guests[0].on_ground, "the claim stands");
    assert_eq!(corrected(&rx), under(63));
}

#[test]
fn a_moving_refused_claim_is_told_the_blocks_ahead_in_chunks_it_tracks() {
    // Walking a floor the server doesn't have, a sprinting client is on the next cell before its
    // correction arrives: the blocks a block and two ahead are told with those under it. In a
    // chunk the client doesn't track, under it or ahead: none.
    let east = [(0, 0), (0, -1)];
    for (x, tracked, told) in [
        (0.5, &east[..], vec![0, 1, 2]),
        (-0.5, &AROUND[..], vec![-3, -2, -1]),
        (-0.5, &east[..], vec![]),
    ] {
        let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
        hub.set_anticheat(quiet());
        hub.guests
            .update(0, |g| g.sent_chunks = tracked.iter().copied().collect());
        claim_the_ground(&mut hub, Vec::new());
        let _ = sent(&rx);
        next_tick(&mut hub, 1);
        let level = claim_the_ground(&mut hub, vec![moved_to(x, 63.0, 1)]);
        assert!(level > 0.9, "refused: {level}");
        let cells = corrected(&rx);
        let mut xs: Vec<i32> = cells.iter().map(|c| c[0]).collect();
        xs.sort_unstable();
        xs.dedup();
        assert_eq!(xs, told, "moving {x}: {cells:?}");
        assert!(cells.iter().all(|c| [62, 61].contains(&c[1])), "{cells:?}");
    }
}

#[test]
fn a_column_the_server_does_not_hold_is_not_told() {
    // A column under the body that the server doesn't hold reads as air: the claim is not judged
    // (every corner of the probe box must be loaded), so it is neither refused nor told cells that
    // could take a block from the client.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
    hub.set_anticheat(quiet());
    let held = [(-1, 0), (0, 0)];
    claim_the_ground_in(&mut hub, Vec::new(), &held);
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    let level = claim_the_ground_in(&mut hub, vec![to(63.0, 1)], &held);
    assert_eq!(level, 0.0, "not judged");
    assert!(corrected(&rx).is_empty());
}

#[test]
fn an_edge_step_spends_no_repairs_grace() {
    // A claim that stood with nothing around the body (an edge step) is told the blocks under it,
    // but begins no repair: a refused claim soon after is flagged, and its own repair's grace runs
    // from there.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), placed()]);
    let mut config = quiet();
    config.ground.enabled = false;
    hub.set_anticheat(config);
    hub.guests.update(0, |g| g.loading = false);
    claim_the_ground(&mut hub, Vec::new());
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    claim_the_ground(&mut hub, vec![on_the_ground()]);
    assert_eq!(corrected(&rx), under(63), "the edge step told");

    hub.anticheat.as_deref_mut().unwrap().config.ground.enabled = true;
    next_tick(&mut hub, 10);
    let refused = claim_the_ground(&mut hub, vec![to(63.0, 1)]);
    assert!(refused > 0.9, "flagged: {refused}");
    next_tick(&mut hub, 15);
    let later = claim_the_ground(&mut hub, vec![moved_to(0.5, 63.0, 1)]);
    assert!(later <= refused, "in its repair's grace: {refused} {later}");
}

#[test]
fn a_burst_of_refused_claims_is_told_once_a_tick() {
    // Client ticks heard together, each claiming the ground somewhere new: one send that tick.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
    hub.set_anticheat(quiet());
    claim_the_ground(&mut hub, Vec::new());
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    let tick_end = || S::ClientTickEnd(horizon_protocol::packets::Empty);
    let burst = vec![
        to(63.0, 1),
        tick_end(),
        to(62.0, 1),
        tick_end(),
        to(61.0, 1),
    ];
    claim_the_ground(&mut hub, burst);
    assert_eq!(hub.guests[0].position, [0.0, 61.0, 0.0], "all three moved");
    assert_eq!(corrected(&rx), under(62));
    // The next tick, told again.
    next_tick(&mut hub, 1);
    claim_the_ground(&mut hub, vec![to(60.0, 1)]);
    assert_eq!(corrected(&rx), under(59));
}

#[test]
fn a_refused_claim_after_a_floating_one_in_a_tick_is_told() {
    // A lagged burst: a claim that stood with nothing around the body, then one refused lower.
    // The refused one is told its cells too, and begins its repair.
    let (mut hub, rx) = standing_heard(vec![placed()]);
    hub.set_anticheat(quiet());
    hub.guests.update(0, |g| g.loading = false);
    assert_eq!(claim_the_ground(&mut hub, Vec::new()), 0.0);
    let first = claim_the_ground(&mut hub, vec![on_the_ground(), to(63.0, 1)]);
    assert!(first > 0.9, "refused: {first}");
    let both: Vec<_> = under(63).into_iter().chain(under(62)).collect();
    assert_eq!(corrected(&rx), both);
    next_tick(&mut hub, 1);
    let again = claim_the_ground(&mut hub, vec![moved_to(0.5, 63.0, 1)]);
    assert!(again <= first, "in its repair's grace: {first} {again}");
}

/// A guest that placed a block the server refused, told the blocks under its refused claim at
/// `(0, 63, 0)` on tick 11 (a repair's grace begins): its hub, packets and the claim's `ground`
/// level.
fn repaired() -> (Hub, std::sync::mpsc::Receiver<crate::lan::Out>, f32) {
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), placed()]);
    hub.set_anticheat(quiet());
    claim_the_ground(&mut hub, Vec::new());
    next_tick(&mut hub, 1);
    let level = claim_the_ground(&mut hub, vec![to(63.0, 1)]);
    assert!(level > 0.9, "refused: {level}");
    assert_eq!(corrected(&rx), under(62));
    (hub, rx, level)
}

#[test]
fn a_claim_at_the_height_told_away_from_the_cells_told_is_flagged() {
    // Four blocks east of the cells told, at their height: no block it was told about is under
    // it, over air or over water.
    for water in [
        Vec::new(),
        under(62).iter().map(|c| [c[0] + 5, c[1], c[2]]).collect(),
    ] {
        let (mut hub, _rx, level) = repaired();
        if !water.is_empty() {
            let states: [(Arc<str>, bool); 2] = [
                ("minecraft:air".into(), false),
                ("minecraft:water".into(), true),
            ];
            hub.encoder = ChunkEncoder::new(
                states,
                &horizon_protocol::registry::Builtin::default(),
                &[],
                &[],
            );
        }
        next_tick(&mut hub, 1);
        let away = claim_the_ground_over(&mut hub, vec![moved_to(5.0, 63.0, 1)], &AROUND, &water);
        assert!(
            away > level,
            "flagged, water {}: {level} {away}",
            !water.is_empty()
        );
        // Beside the cells told, two blocks on: in the grace.
        let (mut hub, _rx, level) = repaired();
        next_tick(&mut hub, 1);
        let beside = claim_the_ground(&mut hub, vec![moved_to(2.0, 63.0, 1)]);
        assert!(beside <= level, "in the grace: {level} {beside}");
    }
}

#[test]
fn a_claim_in_another_level_has_no_grace() {
    // It went to the Nether, the server with it, and claims the ground over the same cells there:
    // flagged, and told those cells there, which it wasn't.
    let (mut hub, rx, level) = repaired();
    hub.config.dimension = "minecraft:the_nether".into();
    hub.guests
        .update(0, |g| g.dimension = "minecraft:the_nether".into());
    // It placed a block there first: a grace of its own, from that claim, not from the Overworld's
    // repair (a tick older), however recent that repair's sends.
    next_tick(&mut hub, 1);
    claim_the_ground(&mut hub, vec![placed()]);
    let there = claim_the_ground(&mut hub, vec![to(62.5, 1)]);
    assert!(there > level, "flagged: {level} {there}");
    assert_eq!(corrected(&rx), under(62), "told there");
    // 21 ticks after the Overworld's repair began, 20 after this one.
    next_tick(&mut hub, 20);
    let later = claim_the_ground(&mut hub, vec![moved_to(0.1, 62.5, 1)]);
    assert!(later <= there, "in its own grace: {there} {later}");
}

#[test]
fn a_trip_to_another_level_and_back_forgets_the_repair() {
    // To the Nether and back right after a repair, with no block used or claim there. Back at the
    // same spot, its claim over the same cells is told them again, and a block placed there begins
    // a grace, as for a guest that never had that repair.
    let (mut hub, rx, _) = repaired();
    for dimension in ["minecraft:the_nether", "minecraft:overworld"] {
        hub.config.dimension = dimension.into();
        with_input_context(|ctx| hub.change_level(0, [0.0, 63.0, 0.0], 0.0, None, false, 0, ctx));
    }
    hub.guests.update(0, |g| {
        g.sent_chunks.extend(AROUND);
        g.center = Some((0, 0));
    });
    next_tick(&mut hub, 1);
    let (id, [x, y, z]) = hub.guests[0].awaiting_teleport.expect("a teleport waits");
    let accepted = S::AcceptTeleportation(play::AcceptTeleportation {
        id,
        x,
        y,
        z,
        yaw: 0.0,
        pitch: 0.0,
    });
    claim_the_ground(&mut hub, vec![accepted, placed()]);
    let _ = sent(&rx);
    next_tick(&mut hub, 1);
    let before = claim_the_ground(&mut hub, Vec::new());
    let back = claim_the_ground(&mut hub, vec![to(62.5, 1)]);
    assert!(back > before, "flagged: {before} {back}");
    assert_eq!(corrected(&rx), under(62), "told again");
    next_tick(&mut hub, 1);
    let on = claim_the_ground(&mut hub, vec![moved_to(0.1, 62.5, 1)]);
    assert!(on <= back, "in its grace: {back} {on}");
}

#[test]
fn a_block_use_whose_claim_had_nothing_to_tell_begins_no_grace() {
    // A block used, then its refused claim in chunks the client doesn't track: nothing to tell,
    // and no grace. A refused claim five blocks east after that is no ghost block of that use:
    // flagged, and so is the next.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), placed()]);
    hub.set_anticheat(quiet());
    hub.guests.update(0, |g| g.sent_chunks.clear());
    claim_the_ground(&mut hub, Vec::new());
    next_tick(&mut hub, 1);
    let first = claim_the_ground(&mut hub, vec![to(63.0, 1)]);
    assert!(first > 0.9, "refused: {first}");
    assert!(corrected(&rx).is_empty(), "nothing to tell");
    hub.guests.update(0, |g| g.sent_chunks.extend(AROUND));
    next_tick(&mut hub, 1);
    let away = claim_the_ground(&mut hub, vec![moved_to(5.0, 63.0, 1)]);
    assert!(!corrected(&rx).is_empty(), "told there");
    next_tick(&mut hub, 1);
    let on = claim_the_ground(&mut hub, vec![moved_to(5.1, 63.0, 1)]);
    assert!(away > first && on > away, "flagged: {first} {away} {on}");
}

#[test]
fn a_block_used_out_of_reach_begins_no_grace() {
    // A use six blocks east, out of the player's reach, then claims over that block's cells.
    let far = S::UseItemOn(play::UseItemOn {
        hand: 0,
        pos: [6, 61, 0],
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        inside: false,
        world_border: false,
        sequence: 1,
    });
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0), far]);
    hub.set_anticheat(quiet());
    claim_the_ground(&mut hub, Vec::new());
    next_tick(&mut hub, 1);
    let first = claim_the_ground(&mut hub, vec![moved_to(5.0, 63.0, 1)]);
    assert!(first > 0.9, "refused: {first}");
    assert!(!corrected(&rx).is_empty(), "told");
    next_tick(&mut hub, 1);
    let on = claim_the_ground(&mut hub, vec![moved_to(5.1, 63.0, 1)]);
    assert!(on > first, "flagged: {first} {on}");
}

#[test]
fn a_refused_claim_alone_begins_no_grace() {
    // Claims of the ground over air without a block used there, on and on: each is flagged, with
    // the pauses between them longer than a repair or not.
    let (mut hub, rx) = standing_heard(vec![to(63.5, 0)]);
    hub.set_anticheat(quiet());
    claim_the_ground(&mut hub, Vec::new());
    for (k, pause) in [1, 1, 1, 110, 1, 1].into_iter().enumerate() {
        next_tick(&mut hub, pause);
        // The level by then, decayed.
        let before = claim_the_ground(&mut hub, Vec::new());
        let x = 0.1 * k as f64;
        let level = claim_the_ground(&mut hub, vec![moved_to(x, 63.0, 1)]);
        assert!(level > before, "claim {k} flagged: {before} {level}");
    }
    assert!(!corrected(&rx).is_empty(), "told");
    // A while later, a block used there: a ghost block it may stand on, and its repair's grace.
    next_tick(&mut hub, 110);
    claim_the_ground(&mut hub, vec![placed()]);
    next_tick(&mut hub, 1);
    let before = claim_the_ground(&mut hub, Vec::new());
    let first = claim_the_ground(&mut hub, vec![moved_to(0.6, 63.0, 1)]);
    assert!(first > before, "flagged: {before} {first}");
    next_tick(&mut hub, 1);
    let next = claim_the_ground(&mut hub, vec![moved_to(0.7, 63.0, 1)]);
    assert!(next <= first, "in the grace: {first} {next}");
    // Blocks used there again and again after that grace, each with its claims, for longer than a
    // repair's gap: no new grace while it claims.
    for k in 0..6 {
        next_tick(&mut hub, 25);
        claim_the_ground(&mut hub, vec![placed()]);
        let before = claim_the_ground(&mut hub, Vec::new());
        let x = 0.8 + 0.2 * f64::from(k);
        let used = claim_the_ground(&mut hub, vec![moved_to(x, 63.0, 1)]);
        next_tick(&mut hub, 1);
        let after = claim_the_ground(&mut hub, vec![moved_to(x + 0.1, 63.0, 1)]);
        assert!(
            used > before && after > used,
            "use {k} flagged: {before} {used} {after}"
        );
    }
}

#[test]
fn a_claim_after_the_grace_without_a_new_repair_is_flagged() {
    // The grace is over, and the same spot is claimed again: the cells are told again, in the same
    // repair, and each claim is flagged; no claim begins a new grace.
    let (mut hub, rx, _) = repaired();
    next_tick(&mut hub, 30);
    // The level by then, decayed.
    let before = claim_the_ground(&mut hub, Vec::new());
    let again = claim_the_ground(&mut hub, vec![moved_to(0.1, 63.0, 1)]);
    assert!(again > before, "flagged: {before} {again}");
    assert!(!corrected(&rx).is_empty(), "told again");
    next_tick(&mut hub, 1);
    let next = claim_the_ground(&mut hub, vec![moved_to(0.2, 63.0, 1)]);
    assert!(next > again, "flagged: {again} {next}");
}

#[test]
fn without_the_anticheat_a_floating_claim_is_told_as_vanilla_does() {
    // No anticheat: vanilla's forceSendPlayerSupportBlocks, the four cells under where the server
    // has the player, once in 200 ticks.
    let (mut hub, rx) = standing_heard(Vec::new());
    hub.ticks = 300;
    hub.guests.update(0, |g| g.loading = false);
    assert!(hub.anticheat.is_none());
    claim_the_ground(&mut hub, vec![on_the_ground()]);
    assert_eq!(corrected(&rx), under(63)[..4].to_vec());
    next_tick(&mut hub, 1);
    claim_the_ground(&mut hub, vec![on_the_ground()]);
    assert!(corrected(&rx).is_empty(), "not again within 200 ticks");
}
