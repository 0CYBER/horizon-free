//! The anticheat's recorder against the packet stream: windows written while honest and lying
//! clients play (with a push, a teleport, an effect given and taken, a block changed), played again
//! from their files through the same replay, give the same flags, tick for tick. Any difference is
//! the recorder's.

use super::*;
use crate::lan::prediction::excuse::{self, Live};
use crate::lan::prediction::launch::{self, Launch};
use crate::lan::prediction::turn::Turn;
use crate::lan::prediction::window::test_scene::FixtureScene;
use crate::lan::prediction::window::{self, Again, Verdict, Window, codec};
use crate::lan::recorder::{Level, Recorder, play_turn};
use crate::motion::closest_space::closest_space_nudge;
use horizon_anticheat::RecorderConfig;
use horizon_core::geometry::Aabb;

const DIM: &str = "minecraft:overworld";
/// The level a player changes to ([`Event::ChangeLevelAfterTurn`]): the same blocks, by another name.
const NETHER: &str = "minecraft:the_nether";

thread_local! {
    /// The level the player is in on this test's thread.
    static LEVEL: std::cell::Cell<&'static str> = const { std::cell::Cell::new(DIM) };
}

thread_local! {
    /// Replayed ticks on this test's thread that started with the player pushed out of a wall.
    static NUDGED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn recorder_config() -> RecorderConfig {
    RecorderConfig {
        enabled: true,
        alerts_only: false,
        before_seconds: 20,
        after_seconds: 10,
        max_seconds: 60,
        sample_rate: 0.0,
        ..RecorderConfig::default()
    }
}

/// The game's part of the server's tick for the anticheat, as `Game::guest_replay` and
/// `Game::lan_recorder_tick` do it: the turn through the recorder, the excuse by the game's rules
/// (the scene has no entities, and no firework), the flags, the ping, and the windows due. Returns
/// the turn's ticks that counted.
fn turn(bench: &mut Bench, mod_boxes: &[Aabb]) -> Option<Over> {
    let fixture = bench.f;
    let tick = bench.hub.ticks;
    let mut recorder = bench
        .hub
        .anticheat
        .as_deref_mut()
        .and_then(|ac| ac.recorder.take());
    let world = &mut *bench.world;
    if let Some(r) = recorder.as_deref_mut() {
        r.heard_blocks(LEVEL.get(), &mut *world);
    }
    let over = bench.hub.guests.update(0, |g| {
        let inputs = Turn {
            held: false,
            waiting: g.awaiting_teleport.is_some(),
            position: g.position,
            tolerance: 0.03,
            blatant_speed: 0.25,
        };
        let run = |body: &mut PlayerMotion, keys, sprinting| {
            body.nudge = closest_space_nudge(body, &*world, &fixture.suffocation, mod_boxes);
            if body.nudge != [None; 2] {
                NUDGED.set(NUDGED.get() + 1);
            }
            MotionWorld {
                entities: mod_boxes,
                player: body,
                scene: &mut *world,
                assets: &fixture.assets,
                collision_binding: &fixture.collision,
                resources: &fixture.motion,
                health: &fixture.motion.health,
                tag_items: None,
                block_registries: None,
                loop_context: crate::test_resources::server_loop_context(),
                damage_hooks: &crate::health::DamageHooks::NONE,
            }
            .replayed_tick(keys, sprinting)
        };
        play_turn(
            g,
            recorder.as_deref_mut(),
            LEVEL.get(),
            inputs,
            tick,
            mod_boxes,
            run,
        )
    });
    if let Some(ac) = bench.hub.anticheat.as_deref_mut() {
        ac.recorder = recorder;
    }
    let recording = bench
        .hub
        .anticheat
        .as_deref()
        .and_then(|ac| ac.recorder.as_deref())
        .is_some_and(Recorder::recording);
    let g = &bench.hub.guests[0];
    let conn = g.conn;
    let live = Live {
        g,
        world: &*bench.world,
        entities: &[],
        guests: &bench.hub.guests,
        disguised: &Default::default(),
    };
    let (judged, seen) = excuse::judge(over.as_ref(), &live, Default::default(), recording);
    if let Some(seen) = seen
        && let Some(r) = bench
            .hub
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
    {
        r.excuse(conn, tick, &seen);
    }
    if let Some(over) = over {
        if judged != excuse::Judged::Counted {
            bench
                .hub
                .guests
                .update(0, |g| g.replay.as_deref_mut().unwrap().excuse());
        }
        if judged == excuse::Judged::Glide {
            bench.hub.anticheat_glide(conn, &over, LEVEL.get(), "none");
        } else if judged == excuse::Judged::Counted {
            let replay = bench.hub.guests[0].replay.as_deref().unwrap();
            let (agreed, boundary) = (replay.agreed(), replay.blatant_boundary());
            let _ =
                bench
                    .hub
                    .anticheat_prediction(conn, &over, agreed, boundary, LEVEL.get(), "none");
        }
    }
    bench.hub.anticheat_ping();
    tick_end(bench, |_| true);
    over
}

fn tick_end(bench: &mut Bench, live: impl Fn(u32) -> bool) {
    let f = bench.f;
    let tick = bench.hub.ticks;
    let world = &mut *bench.world;
    let Some(r) = bench
        .hub
        .anticheat
        .as_deref_mut()
        .and_then(|ac| ac.recorder.as_deref_mut())
    else {
        return;
    };
    r.heard_blocks(LEVEL.get(), &mut *world);
    let world = &*world;
    // The level left too, where a window sealed there is made.
    let both = [Level { dim: DIM, world }, Level { dim: NETHER, world }];
    let levels = if LEVEL.get() == DIM {
        &both[..1]
    } else {
        &both[..]
    };
    r.tick_end(tick, levels, live, |state| {
        let s = f.assets.registry.state(BlockStateId(state as _))?;
        let mut properties: Vec<(String, String)> = s
            .properties
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        properties.sort();
        Some((s.name.clone(), properties))
    });
}

/// What a client does at a tick of its run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    /// The server pushes it (ClientboundSetEntityMotionPacket), which it takes next tick.
    Push([f64; 3]),
    /// The server teleports it (a `/tp`).
    Teleport([f64; 3]),
    /// The same after its turn (a setback, a command later in the tick): no turn has it there.
    TeleportAfterTurn([f64; 3]),
    /// A respawn there after its turn, in the level it is in (`Hub::respawn`): the client takes its
    /// teleport at once, in the next turn.
    RespawnAfterTurn([f64; 3]),
    /// [`Event::Mark`] after its turn: no turn of its tick comes after it.
    MarkAfterTurn,
    /// A change to [`NETHER`] there after its turn (`Hub::change_level`, no portal): the client
    /// takes its teleport at once, in the next turn.
    ChangeLevelAfterTurn([f64; 3]),
    /// A turn of another player's after its turn, which the recorder keeps.
    OtherTurnAfterTurn,
    /// The chunk at these chunk coordinates gone from the server's level after its turn.
    Unload(i32, i32),
    /// Slow Falling given or taken.
    SlowFalling(bool),
    /// A block of stone set beside it.
    Block,
    /// Stone written beside it in bulk (`World::edit_runs`, a mod's or a command's fill), three
    /// columns of three; and one written as a transaction does (`World::set_stored`).
    Bulk,
    Stored,
    /// Its chunk put in again whole, with a block changed (a chunk loaded over the resident one).
    Reload,
    /// Stone where its body is, at its feet: it is pushed out sideways.
    Bury,
    /// A mod puts a solid box through the player for this turn only.
    ModBox,
    /// It goes this far faster (a speed cheat) or up (a fly) than its keys take it.
    Speed(f64),
    Fly(f64),
    /// A flag of the test's own, to open a window on honest play.
    Mark,
    /// Three client ticks heard in one server tick; on the first, which takes a teleport sent, the
    /// client says it is this much farther than it went, and goes on from there.
    Away([f64; 3]),
    /// Stone two high seven blocks off toward the yard's middle along x, and a push toward the
    /// middle (a blast), a little more along x than z: the wall stops the move along x, which a
    /// collision takes first, and the one along z goes on, far from it.
    Dash,
    /// These keys held, not the pilot's.
    Keys(u8),
    /// A Riptide trident raised (ServerboundUseItemPacket, before the tick's move): the client
    /// slowed from then, as the server's copy is.
    Raise,
    /// The same use heard alone: the rest of its client tick comes with the next server tick.
    RaiseAlone,
    /// This many client ticks heard in one server tick, the last letting go of a Riptide trident
    /// of this level after its charge: the push along the look, the spin and the lift off the
    /// ground, which the game tells the record of (`Record::launched`). The client's push is a
    /// fiftieth stronger than the replay's: within what the launch allows, past the tolerance, so
    /// the launch judges the spin's ticks.
    Launch(u8, usize),
}

/// A run: the scene, where it starts, how long, and its events by tick.
struct Run {
    yard: Yard,
    seed: u64,
    ticks: usize,
    events: Vec<(std::ops::Range<usize>, Event)>,
}

/// What a run came to: the windows written, each turn's outcome as bytes, the turns, those
/// with ticks that counted, and the levels at the end.
struct Recorded {
    windows: Vec<Window>,
    /// The windows handed to the writer.
    sent: u64,
    outcomes: Vec<Vec<u8>>,
    turns: u32,
    counted: u32,
    levels: [f32; 2],
    /// The time the turns took, the longest, and the most the recorder held.
    spent: std::time::Duration,
    worst: std::time::Duration,
    memory: usize,
    /// Where the server had the player after an [`Event::Away`].
    away: Option<[f64; 3]>,
    /// Where the client was before and after the tick of an [`Event::Dash`].
    dashed: Option<[Vec3; 2]>,
    /// The server ticks that heard an [`Event::Launch`], and whether it lifted.
    launched: Vec<(u64, bool)>,
}

/// The server pushes the client (ClientboundSetEntityMotionPacket): the motion it takes next tick.
fn push(bench: &mut Bench, v: [f64; 3]) -> [f64; 3] {
    let v = horizon_protocol::buf::LpVec3::quantize(v);
    bench.hub.guests.update(0, |g| {
        let id = g.entity_id;
        g.send(&C::SetEntityMotion(play::SetEntityMotion {
            id,
            velocity: v,
        }));
    });
    v
}

/// Where a run's windows go.
#[derive(Clone, Copy)]
enum Kept<'a> {
    /// No recorder.
    Off,
    /// To the test, as they are made.
    Channel,
    /// Through the recorder's writer thread, to files in this folder.
    Files(&'a std::path::Path),
}

fn mark(bench: &mut Bench) {
    let conn = bench.hub.guests[0].conn;
    let tick = bench.hub.ticks;
    let ac = bench.hub.anticheat.as_deref_mut().unwrap();
    if let Some(r) = ac.recorder.as_deref_mut() {
        r.flag(conn, "mark", 0.0, 0.0, false, false, tick, false);
    }
}

/// Plays `run`, its windows kept as `kept` says.
fn record(f: &'static Vanilla, run: &Run, kept: Kept) -> Recorded {
    LEVEL.set(DIM);
    let mut rng = Rng::new(run.seed);
    let mut world = scene(f, run.yard, &mut rng);
    let start = place(f, &world, &mut rng, false);
    let mut bench = Bench::new(f, &mut world, start);
    let (send, windows) = std::sync::mpsc::sync_channel(64);
    bench.hub.set_anticheat(recording());
    bench.hub.anticheat.as_deref_mut().unwrap().recorder = match kept {
        Kept::Off => None,
        Kept::Channel => Some(Box::new(Recorder::with_sender(recorder_config(), send))),
        Kept::Files(dir) => Some(Box::new(Recorder::new(
            RecorderConfig {
                dir: dir.display().to_string(),
                // The test's folder is wherever the machine keeps temporary files.
                min_free_gb: 0.0,
                ..recorder_config()
            },
            String::new(),
        ))),
    };
    // The client has the chunks around the scene, as the server sent them.
    bench.hub.guests.update(0, |g| {
        g.sent_chunks
            .extend((-8..=8).flat_map(|x| (-8..=8).map(move |z| (x, z))));
    });
    bench.hub.guests.update(0, |g| {
        g.record
            .get_or_insert_default()
            .teleported([start.x, start.y, start.z], false);
    });
    let stone = state(f, "minecraft:stone", false).unwrap();
    let mut pilot = Pilot::new(&mut rng);
    let mut pushed: Option<[f64; 3]> = None;
    let (mut turns, mut counted) = (0, 0);
    let (mut outcomes, mut spent, mut memory) = (Vec::new(), std::time::Duration::ZERO, 0);
    let mut worst = std::time::Duration::ZERO;
    let mut server_away = None;
    let (mut dash_from, mut dashed) = (None, None);
    let mut launched = Vec::new();
    let mut other = None;
    for i in 0..run.ticks {
        let events: Vec<Event> = run
            .events
            .iter()
            .filter(|(at, _)| at.contains(&i))
            .map(|(_, e)| *e)
            .collect();
        // What the server sent last tick, handled before this one.
        if let Some(v) = pushed.take() {
            bench.client.velocity = Vec3::new(v[0], v[1], v[2]);
        }
        for event in &events {
            match *event {
                Event::Speed(d) => {
                    let yaw = f64::from(bench.client.yaw).to_radians();
                    bench.client.position.x -= yaw.sin() * d;
                    bench.client.position.z += yaw.cos() * d;
                }
                Event::Fly(d) => bench.client.position.y += d,
                Event::SlowFalling(on) => bench.client.status.slow_falling = on,
                _ => {}
            }
        }
        let away = events.iter().find_map(|e| match *e {
            Event::Away(off) => Some(off),
            _ => None,
        });
        let release = events.iter().find_map(|e| match *e {
            Event::Launch(level, n) => Some((level, n)),
            _ => None,
        });
        let held = events.iter().find_map(|e| match *e {
            Event::Keys(keys) => Some(keys),
            _ => None,
        });
        match (away, release) {
            (Some(off), _) => {
                burst(&mut bench, &mut pilot, &mut rng, off);
                server_away = Some(bench.hub.guests[0].position);
            }
            (None, Some(release)) => {
                let keys = held.unwrap_or(0);
                let lift = riptide(&mut bench, &mut pilot, &mut rng, release, keys);
                launched.push((bench.hub.ticks, lift));
            }
            (None, None) => {
                let (input, yaw) = pilot.next(&mut rng);
                let input = held.unwrap_or(input);
                if events.contains(&Event::Raise) {
                    raise(&mut bench, input, yaw);
                } else if events.contains(&Event::RaiseAlone) {
                    raise_alone(&mut bench, yaw);
                } else {
                    bench.tick(input, yaw, Claim::Honest, 0);
                }
            }
        }
        if bench.kicked().is_some() {
            break;
        }
        if let Some(from) = dash_from.take() {
            dashed = Some([from, bench.client.position]);
        }
        for event in &events {
            match *event {
                Event::Push(v) => pushed = Some(push(&mut bench, v)),
                Event::Dash => {
                    let p = bench.client.position;
                    let toward = |v: f64| if v < f64::from(EDGE) / 2.0 { 1.0 } else { -1.0 };
                    let (sx, sz) = (toward(p.x), toward(p.z));
                    let (x, y, z) = (
                        (p.x + 7.0 * sx).floor() as i32,
                        p.y.floor() as i32,
                        p.z.floor() as i32,
                    );
                    for y in y..y + 2 {
                        let _ = bench.world.set(x, y, z, stone);
                    }
                    pushed = Some(push(&mut bench, [12.0 * sx, 0.0, 11.0 * sz]));
                    dash_from = Some(p);
                }
                Event::Teleport(to) => bench.hub.teleport(0, Some(to)),
                Event::SlowFalling(on) => bench.hub.guests.update(0, |g| {
                    let id = g.entity_id;
                    if on {
                        g.effects
                            .add(crate::effects::EffectInstance::new("slow_falling", 600, 0));
                        g.send(&C::UpdateMobEffect(play::UpdateMobEffect {
                            id,
                            effect: 0,
                            amplifier: 0,
                            duration: 600,
                            flags: 0,
                        }));
                    } else {
                        g.effects.list.clear();
                        g.send(&C::RemoveMobEffect(play::RemoveMobEffect { id, effect: 0 }));
                    }
                }),
                Event::Block => {
                    let p = bench.client.position;
                    let (x, y, z) = (
                        p.x.floor() as i32 + 1,
                        p.y.floor() as i32,
                        p.z.floor() as i32,
                    );
                    let _ = bench.world.set(x, y, z, stone);
                }
                Event::Bulk => {
                    let p = bench.client.position;
                    let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                    let runs: Vec<crate::block_edit::Run> = (-1..=1)
                        .map(|dz| crate::block_edit::Run {
                            x: x - 2,
                            z: z + dz,
                            y0: y,
                            y1: y + 2,
                            state: stone.0,
                            only: None,
                        })
                        .collect();
                    let _ = bench.world.edit_runs(&runs, |_, _| true, |_| false);
                }
                Event::Stored => {
                    let p = bench.client.position;
                    let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                    bench.world.set_stored(x, y, z - 2, stone);
                }
                Event::Bury => {
                    let p = bench.client.position;
                    let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                    let _ = bench.world.set(x, y, z, stone);
                }
                Event::Reload => {
                    let p = bench.client.position;
                    let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                    let key = (x >> 4, z >> 4);
                    let mut chunk = (**bench.world.chunks.get(&key).unwrap()).clone();
                    chunk.set(x & 15, y + 2, z & 15, stone.0);
                    bench.world.chunks.insert(key, std::sync::Arc::new(chunk));
                }
                Event::Mark => mark(&mut bench),
                _ => {}
            }
        }
        turns += 1;
        let began = std::time::Instant::now();
        let solid = events
            .contains(&Event::ModBox)
            .then(|| bench.client.bounds());
        let over = turn(&mut bench, solid.as_slice());
        spent += began.elapsed();
        worst = worst.max(began.elapsed());
        for event in &events {
            match *event {
                Event::TeleportAfterTurn(to) => bench.hub.teleport(0, Some(to)),
                Event::RespawnAfterTurn(to) => respawn(&mut bench, to),
                Event::MarkAfterTurn => mark(&mut bench),
                Event::Unload(x, z) => {
                    bench.world.chunks.remove(&(x, z));
                }
                Event::ChangeLevelAfterTurn(to) => change_level(&mut bench, to),
                Event::OtherTurnAfterTurn => {
                    let g = other.get_or_insert_with(|| other_guest(f, start));
                    other_turn(&mut bench, g);
                }
                _ => {}
            }
        }
        counted += u32::from(over.is_some_and(|o| o.ticks > 0 || o.gross > 0));
        let mut w = codec::W::default();
        w.opt(over.as_ref(), codec::put_over);
        outcomes.push(w.0);
        let ac = bench.hub.anticheat.as_deref().unwrap();
        memory = memory.max(ac.recorder.as_deref().map_or(0, Recorder::memory));
    }
    let levels = [Check::Prediction, Check::Blatant].map(|c| bench.level(c));
    // The player leaves: what is open is written.
    tick_end(&mut bench, |_| false);
    let r = bench.hub.anticheat.as_deref().unwrap().recorder.as_deref();
    if matches!(kept, Kept::Channel) {
        assert_eq!(r.map_or(0, |r| r.dropped), 0, "no window dropped");
    }
    Recorded {
        sent: r.map_or(0, |r| r.sent),
        windows: windows.try_iter().collect(),
        outcomes,
        turns,
        counted,
        levels,
        spent,
        worst,
        memory,
        away: server_away,
        dashed,
        launched,
    }
}

/// Where a click goes in a tick's packets: after the answers to the server, before the keys and
/// the move (`Minecraft.handleKeybinds` runs before the player's tick).
fn before_move(sent: &[S]) -> usize {
    sent.iter()
        .position(|s| !matches!(s, S::Pong(_) | S::AcceptTeleportation(_)))
        .unwrap_or(sent.len())
}

/// [`Event::Raise`]: the use, and the client slowed from this tick, as the server's copy (the
/// client's of the tick before) is too.
fn raise(bench: &mut Bench, input: u8, yaw: f32) {
    (
        bench.client.item_use_speed,
        bench.client.item_use_slows_sprint,
    ) = (Some(0.2), true);
    let (mut sent, _) = bench.step(input, yaw, Claim::Honest, 0);
    let at = before_move(&sent);
    sent.insert(at, use_packet(yaw));
    bench.serve(sent);
    judged(bench);
}

/// [`Event::RaiseAlone`]: the use alone in a server tick; the client slowed from its tick on.
fn raise_alone(bench: &mut Bench, yaw: f32) {
    (
        bench.client.item_use_speed,
        bench.client.item_use_slows_sprint,
    ) = (Some(0.2), true);
    let mut packets = bench.pongs();
    packets.push(use_packet(yaw));
    bench.serve(packets);
    judged(bench);
}

fn use_packet(yaw: f32) -> S {
    S::UseItem(play::UseItem {
        hand: 0,
        sequence: 1,
        yaw,
        pitch: 0.0,
    })
}

/// The game's verdict on the use, once it handled it (`Game::guest_use_judged`): a trident
/// slows to a fifth.
fn judged(bench: &mut Bench) {
    bench.hub.guests.update(0, |g| {
        if let Some(record) = g.record.as_mut() {
            record.judged(1, Some((0.2, true)));
        }
    });
}

/// [`Event::Launch`]: `n` client ticks heard in one server tick, the last letting go of a Riptide
/// trident of `level` (`TridentItem.releaseUsing` on the client: the push along the look, the
/// spin, the lift off the ground), and the game telling the record of the launch once the hub has
/// heard the release. The keys are `keys`. Whether it lifted.
fn riptide(
    bench: &mut Bench,
    pilot: &mut Pilot,
    rng: &mut Rng,
    (level, n): (u8, usize),
    keys: u8,
) -> bool {
    let release = n - 1;
    let strength = launch::stock_strength(level);
    let (mut packets, mut lift) = (Vec::new(), false);
    for k in 0..n {
        let (_, yaw) = pilot.next(rng);
        if k == release {
            let push = Launch::new(strength, yaw, 0.0, false)
                .push()
                .map(|v| v * 1.02);
            let c = &mut bench.client;
            c.velocity = c.velocity.add_vector(Vec3::new(push[0], push[1], push[2]));
            c.auto_spin_attack_ticks = i32::from(launch::SPIN);
            (c.item_use_speed, c.item_use_slows_sprint) = (None, false);
            lift = c.ground.on_ground;
            if lift {
                c.position.y += launch::LIFT;
            }
        }
        let (mut sent, _) = bench.step(keys, yaw, Claim::Honest, 0);
        if k == release {
            let at = before_move(&sent);
            sent.insert(
                at,
                S::PlayerAction(play::PlayerAction {
                    action: 6,
                    pos: [0; 3],
                    direction: 0,
                    sequence: 0,
                }),
            );
        }
        packets.extend(sent);
    }
    bench.serve(packets);
    bench.hub.guests.update(0, |g| {
        if let Some(record) = g.record.as_mut() {
            record.launched(strength, lift);
        }
    });
    lift
}

/// [`Event::Away`]: three client ticks in one server tick, the first said to end `off` from where
/// it did. The server takes the place said (it is no farther than a move may go).
fn burst(bench: &mut Bench, pilot: &mut Pilot, rng: &mut Rng, off: [f64; 3]) {
    let pending = bench.hub.guests[0].awaiting_teleport;
    let mut packets = Vec::new();
    for k in 0..3 {
        let (input, yaw) = pilot.next(rng);
        let (mut sent, _) = bench.step(input, yaw, Claim::Honest, 0);
        if k == 0 {
            let p = &mut bench.client.position;
            (p.x, p.y, p.z) = (p.x + off[0], p.y + off[1], p.z + off[2]);
            let [x, y, z] = [p.x, p.y, p.z];
            sent.retain(|s| {
                !matches!(
                    s,
                    S::MovePlayerPos(_)
                        | S::MovePlayerPosRot(_)
                        | S::MovePlayerRot(_)
                        | S::MovePlayerStatus(_)
                )
            });
            let flags = u8::from(bench.client.ground.on_ground);
            let end = sent.len() - 1;
            sent.insert(
                end,
                S::MovePlayerPosRot(play::MovePlayerPosRot {
                    x,
                    y,
                    z,
                    yaw,
                    pitch: 0.0,
                    flags,
                }),
            );
            (bench.told.0, bench.told.1) = ([x, y, z], [yaw, 0.0]);
            // The teleport is taken once, on the first.
            bench.hub.guests.update(0, |g| g.awaiting_teleport = None);
        }
        packets.extend(sent);
    }
    bench
        .hub
        .guests
        .update(0, |g| g.awaiting_teleport = pending);
    bench.serve(packets);
}

/// A window played again from its own file, in a scene of its blocks only, the excuse rules run
/// again on what it holds.
fn again(f: &'static Vanilla, w: &Window) -> Vec<Again> {
    again_as(f, w, Verdict::Rerun)
}

fn again_as(f: &'static Vanilla, w: &Window, verdict: Verdict) -> Vec<Again> {
    let read = Window::from_bytes(&w.to_bytes().unwrap()).unwrap();
    let mut scene = FixtureScene::new(f);
    window::play(&read, &mut scene, verdict, |_, _| {}).unwrap()
}

fn describe(a: &Again) -> String {
    let p = |p: &[crate::lan::prediction::Played]| {
        p.iter()
            .map(|p| format!("{:.6}/{}", p.offset, p.candidate))
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "tick {}: live {:?} {:?} [{}] excused {}; now {:?} {:?} [{}] excused {}",
        a.tick,
        a.live.map(|o| (o.ticks, o.worst, o.gross)),
        a.live_turned,
        p(&a.live_played),
        a.live_excused,
        a.now.map(|o| (o.ticks, o.worst, o.gross)),
        a.now_turned,
        p(&a.now_played),
        a.now_excused,
    )
}

#[track_caller]
fn assert_same_turns(differ: &[String]) {
    assert!(
        differ.is_empty(),
        "{} turns played differently\n{}",
        differ.len(),
        differ[..differ.len().min(8)].join("\n")
    );
}

#[track_caller]
fn assert_replays(f: &'static Vanilla, windows: &[Window]) {
    let mut differ = Vec::new();
    for w in windows {
        assert!(w.blocks.complete);
        differ.extend(again(f, w).iter().filter(|a| !a.same()).map(describe));
    }
    assert_same_turns(&differ);
}

#[track_caller]
fn assert_complete_replay(f: &'static Vanilla, w: &Window) {
    assert!(w.blocks.complete, "the window is incomplete");
    let differ: Vec<_> = again(f, w)
        .iter()
        .filter(|a| !a.same())
        .map(describe)
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

fn runs() -> Vec<Run> {
    use Event::*;
    let mut runs = Vec::new();
    for (k, yard) in [Yard::Shapes, Yard::Pool, Yard::Towers, Yard::Bare]
        .into_iter()
        .enumerate()
    {
        let seed = 11 + k as u64;
        // Honest, with what the server does to a player.
        runs.push(Run {
            yard,
            seed,
            ticks: 1_400,
            events: vec![
                (300..301, Push([0.6, 0.45, -0.3])),
                (520..521, Teleport([24.5, 30.0, 24.5])),
                (700..701, SlowFalling(true)),
                (760..761, SlowFalling(false)),
                (900..901, Block),
                (905..906, Block),
                (930..931, Bulk),
                (940..941, Stored),
                (600..601, Mark),
                (1_000..1_001, Mark),
                (1_300..1_301, Mark),
            ],
        });
        // Lying: a speed cheat, then a fly, around the same.
        runs.push(Run {
            yard,
            seed: seed + 100,
            ticks: 1_400,
            events: vec![
                (300..301, Push([-0.4, 0.42, 0.5])),
                (420..470, Speed(0.12)),
                (640..641, Teleport([24.5, 20.0, 24.5])),
                (820..860, Fly(0.08)),
                (900..901, Block),
                (1_000..1_001, SlowFalling(true)),
                (1_050..1_150, Speed(0.4)),
            ],
        });
    }
    runs
}

#[test]
fn windows_played_again_flag_the_same_ticks() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut windows, mut compared, mut differ, mut live_flags, mut now_flags) =
        (0, 0, Vec::new(), 0, 0);
    let (mut all_turns, mut all_counted, mut bytes) = (0, 0, 0);
    for run in runs() {
        let Recorded {
            windows: written,
            turns,
            counted,
            ..
        } = record(f, &run, Kept::Channel);
        all_turns += turns;
        all_counted += counted;
        assert!(
            !written.is_empty(),
            "{:?} seed {}: no window",
            run.yard,
            run.seed
        );
        for w in &written {
            windows += 1;
            bytes += w.to_bytes().unwrap().len();
            assert!(w.blocks.complete, "{:?}: blocks incomplete", run.yard);
            let recorded = again_as(f, w, Verdict::Recorded);
            for (k, a) in again(f, w).into_iter().enumerate() {
                assert!(
                    recorded[k].same() && recorded[k].now_excused == a.now_excused,
                    "{:?} seed {}: the live verdict plays otherwise at tick {}",
                    run.yard,
                    run.seed,
                    a.tick
                );
                compared += 1;
                live_flags += u32::from(Again::flagged(a.live.as_ref(), a.live_excused));
                now_flags += u32::from(Again::flagged(a.now.as_ref(), a.now_excused));
                if !a.same() {
                    differ.push(format!(
                        "{:?} seed {} window {}: {}",
                        run.yard,
                        run.seed,
                        w.trigger_tick,
                        describe(&a)
                    ));
                }
            }
        }
    }
    println!(
        "recorder fidelity: {windows} windows ({} bytes on average), {compared} turns played again of {all_turns} live ({all_counted} with ticks that counted); flagged live {live_flags}, now {now_flags}; {} differ",
        bytes / windows.max(1),
        differ.len()
    );
    assert!(live_flags > 0, "the lies were never flagged");
    assert!(
        differ.is_empty(),
        "{} turns played differently from their window\n{}",
        differ.len(),
        differ
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Blocks written past `World::set` (in bulk, as a transaction) inside a window are in its log:
/// its start has what was there before, its changes the stone, and it plays again as it went. A
/// chunk put in whole inside a window, which the log can't follow, leaves its blocks incomplete.
#[test]
fn writes_past_set_reach_the_window() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let run = |ticks, events| Run {
        yard: Yard::Bare,
        seed: 31,
        ticks,
        events,
    };
    let written = record(
        f,
        &run(
            500,
            vec![(200..201, Bulk), (200..201, Stored), (300..301, Mark)],
        ),
        Kept::Channel,
    );
    let w = &written.windows[0];
    assert!(w.blocks.complete, "blocks incomplete");
    let stone_at: Vec<[i32; 3]> = w
        .blocks
        .changes
        .iter()
        .filter(|c| w.blocks.palette[c.2 as usize].0 == "minecraft:stone")
        .map(|c| c.1)
        .collect();
    assert_eq!(stone_at.len(), 10, "nine blocks in bulk and one stored");
    for at in &stone_at {
        let start = w.blocks.start.iter().find(|s| s.0 == *at).unwrap();
        assert_ne!(
            w.blocks.palette[start.1 as usize].0, "minecraft:stone",
            "{at:?} starts as it ended"
        );
    }
    let differ = again(f, w).iter().filter(|a| !a.same()).count();
    assert_eq!(differ, 0);

    let reloaded = record(
        f,
        &run(500, vec![(200..201, Reload), (300..301, Mark)]),
        Kept::Channel,
    );
    assert!(
        !reloaded.windows[0].blocks.complete,
        "a chunk put in whole left the blocks complete"
    );
    // Before the window's keyframe it is no loss.
    let early = record(
        f,
        &run(700, vec![(5..6, Reload), (650..651, Mark)]),
        Kept::Channel,
    );
    assert!(!early.windows.is_empty());
    assert!(early.windows.iter().all(|w| w.blocks.complete));
}

/// A player inside a block is pushed out of it on the server's replay, live and played again.
#[test]
fn a_buried_player_is_pushed_out_alike() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let (mut turns, mut differ) = (0, Vec::new());
    for (k, yard) in [Yard::Bare, Yard::Shapes].into_iter().enumerate() {
        let run = Run {
            yard,
            seed: 41 + k as u64,
            ticks: 600,
            events: vec![
                (100..101, Bury),
                (160..161, Bury),
                (220..221, Bury),
                (300..301, Mark),
            ],
        };
        let before = NUDGED.get();
        let written = record(f, &run, Kept::Channel);
        assert!(NUDGED.get() > before, "{yard:?}: never pushed out");
        for w in &written.windows {
            for a in again(f, w) {
                turns += 1;
                if !a.same() {
                    differ.push(format!("{yard:?}: {}", describe(&a)));
                }
            }
        }
    }
    assert!(turns > 0);
    assert_same_turns(&differ);
}

#[test]
fn a_transient_mod_box_pushes_the_same_in_a_saved_window() {
    let Some(f) = fixture() else {
        return;
    };
    let run = Run {
        yard: Yard::Bare,
        seed: 53,
        ticks: 64,
        events: vec![
            (0..64, Event::Keys(0)),
            (20..21, Event::ModBox),
            (25..26, Event::Mark),
        ],
    };
    let before = NUDGED.get();
    let written = record(f, &run, Kept::Channel);
    assert!(NUDGED.get() > before);
    assert!(!written.windows.is_empty());
    assert_replays(f, &written.windows);
}

/// A client takes a teleport sent after its turn (as a setback is) and says it went elsewhere, in a
/// turn of several ticks: the replay's body starts where the teleport took it, where no turn had
/// the player, so the window has the blocks there, and plays again as it went.
#[test]
fn a_teleport_taken_with_a_lie_has_the_blocks_where_the_body_went() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let to = [40.5, f64::from(FLOOR), 40.5];
    let run = Run {
        yard: Yard::Bare,
        seed: 51,
        ticks: 500,
        events: vec![
            (200..201, TeleportAfterTurn(to)),
            (201..202, Away([-6.0, 0.0, 0.0])),
            (230..231, Mark),
        ],
    };
    let written = record(f, &run, Kept::Channel);
    let p = written.away.expect("the burst ran");
    assert!(
        (p[0] - to[0]).hypot(p[2] - to[2]) > 4.0,
        "the server kept the player near the teleport: {p:?}"
    );
    let under = [40, FLOOR - 1, 40];
    assert!(
        written
            .windows
            .iter()
            .any(|w| w.blocks.start.iter().any(|s| s.0 == under)),
        "no window has the floor where the teleport put the player"
    );
    assert_replays(f, &written.windows);
}

/// A blast pushes a player across a wall faster than a block a tick: the collision of the move along
/// x, taken first, reads the wall far from the line the body went, which the window has, complete,
/// and plays again as it went.
#[test]
fn a_fast_move_stopped_by_a_wall_has_the_wall_its_collision_read() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let run = Run {
        yard: Yard::Bare,
        seed: 61,
        ticks: 400,
        events: vec![(200..201, Dash), (205..206, Mark)],
    };
    let written = record(f, &run, Kept::Channel);
    let [from, to] = written.dashed.expect("the dash ran");
    let (dx, dz) = ((to.x - from.x).abs(), (to.z - from.z).abs());
    assert!(
        (5.0..7.0).contains(&dx) && dz > 9.0,
        "the wall didn't stop the move along x alone: {from:?} to {to:?}"
    );
    let wall = [
        (from.x + 7.0 * (to.x - from.x).signum()).floor() as i32,
        from.y.floor() as i32,
        from.z.floor() as i32,
    ];
    assert!(
        written
            .windows
            .iter()
            .any(|w| w.blocks.start.iter().any(|s| s.0 == wall)),
        "no window has the wall at {wall:?}"
    );
    assert_replays(f, &written.windows);
}

/// The recorder changes nothing of what the replay makes of a player: the same runs with it on
/// and off flag the same ticks and end at the same levels. With
/// `ANTICHEAT_RECORDER_COST=1`, what it costs.
#[test]
fn the_recorder_changes_no_turn() {
    let Some(f) = fixture() else {
        return;
    };
    let cost = std::env::var("ANTICHEAT_RECORDER_COST").is_ok_and(|v| v == "1");
    let (mut off_time, mut on_time, mut turns, mut memory) =
        (std::time::Duration::ZERO, std::time::Duration::ZERO, 0, 0);
    let (mut off_worst, mut on_worst) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    let (mut windows, mut bytes, mut steps) = (0usize, 0usize, 0u64);
    for run in runs() {
        let off = record(f, &run, Kept::Off);
        let on = record(f, &run, Kept::Channel);
        assert_eq!(
            off.outcomes.len(),
            on.outcomes.len(),
            "{:?} seed {}",
            run.yard,
            run.seed
        );
        let first = off
            .outcomes
            .iter()
            .zip(&on.outcomes)
            .position(|(a, b)| a != b);
        assert_eq!(
            first, None,
            "{:?} seed {}: turns differ",
            run.yard, run.seed
        );
        assert_eq!(off.levels, on.levels, "{:?} seed {}", run.yard, run.seed);
        (off_time, on_time, turns) = (off_time + off.spent, on_time + on.spent, turns + on.turns);
        memory = memory.max(on.memory);
        (off_worst, on_worst) = (off_worst.max(off.worst), on_worst.max(on.worst));
        let template = PlayerMotion::new(&f.motion, Vec3::ZERO).unwrap();
        for w in &on.windows {
            windows += 1;
            bytes += w.to_bytes().unwrap().len();
            steps += w.steps(&template.attributes).unwrap().len() as u64;
        }
    }
    if cost {
        let rate = |d: std::time::Duration| f64::from(turns) / d.as_secs_f64();
        println!(
            "recorder cost: {turns} turns, {:.0} a second off, {:.0} on ({:+.1}%); the longest {off_worst:?} off, {on_worst:?} on; at most {memory} bytes held for a player; {windows} windows, {} bytes each on average, {:.0} bytes a second of play",
            rate(off_time),
            rate(on_time),
            100.0 * (on_time.as_secs_f64() / off_time.as_secs_f64() - 1.0),
            bytes / windows.max(1),
            bytes as f64 / (steps as f64 / 20.0),
        );
    }
}

/// The recorder as a server runs it: windows through its writer thread to files, which play
/// again from those files as the turns went. `ANTICHEAT_RECORDER_OUT=/dir` writes them there
/// instead of a folder of its own, for the offline runner (`lan::prediction::tests::windows`).
#[test]
fn windows_reach_their_files_and_play_again_from_them() {
    let Some(f) = fixture() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let out = std::env::var_os("ANTICHEAT_RECORDER_OUT").map(std::path::PathBuf::from);
    let dir = out.as_deref().unwrap_or(temp.path());
    let files = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir).map_or(Vec::new(), |entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == window::EXTENSION))
                .collect()
        })
    };
    let before = files().len();
    // An honest run and a lying one.
    let sent: u64 = runs()
        .iter()
        .take(2)
        .map(|run| record(f, run, Kept::Files(dir)).sent)
        .sum();
    assert!(sent > 0, "no window made");
    // The writer is a thread of its own: its files come in their time.
    let began = std::time::Instant::now();
    while files().len() < before + sent as usize && began.elapsed().as_secs() < 60 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let written = files();
    assert_eq!(
        written.len(),
        before + sent as usize,
        "a window not written"
    );
    let (mut turns, mut differ) = (0, 0);
    for path in written {
        let w = Window::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for a in again(f, &w) {
            turns += 1;
            differ += u32::from(!a.same());
        }
    }
    println!("recorder files: {sent} windows written, {turns} turns played again, {differ} differ");
    assert_eq!(differ, 0);
}

/// The body as the window writes it, read back onto a new one: both go on alike, bit for bit,
/// on any keys, in water, on ladders and powder snow, over odd shapes.
#[test]
fn a_body_read_back_moves_as_the_one_written() {
    let Some(f) = fixture() else {
        return;
    };
    for yard in [Yard::Shapes, Yard::Pool, Yard::Towers] {
        for seed in 0..4 {
            let mut rng = Rng::new(seed);
            let mut world = scene(f, yard, &mut rng);
            let high = rng.chance(0.5);
            let start = place(f, &world, &mut rng, high);
            let mut pilot = Pilot::new(&mut rng);
            let tick = |world: &mut World, body: &mut PlayerMotion, input: u8, yaw: f32| {
                body.yaw = yaw;
                MotionWorld {
                    entities: &[],
                    player: body,
                    scene: world,
                    assets: &f.assets,
                    collision_binding: &f.collision,
                    resources: &f.motion,
                    health: &f.motion.health,
                    tag_items: None,
                    block_registries: None,
                    loop_context: crate::test_resources::server_loop_context(),
                    damage_hooks: &crate::health::DamageHooks::NONE,
                }
                .controlled_simulation_tick(keys(input))
                .unwrap();
            };
            let mut body = PlayerMotion::new(&f.motion, start).unwrap();
            body.client_side = true;
            for _ in 0..60 {
                let (input, yaw) = pilot.next(&mut rng);
                tick(&mut world, &mut body, input, yaw);
            }
            let mut w = codec::W::default();
            codec::put_body(&mut w, &body);
            let mut read = PlayerMotion::new(&f.motion, Vec3::ZERO).unwrap();
            codec::get_body(&mut codec::R::new(&w.0), &mut read).unwrap();
            for i in 0..200 {
                let (input, yaw) = pilot.next(&mut rng);
                tick(&mut world, &mut body, input, yaw);
                tick(&mut world, &mut read, input, yaw);
                let bits = |b: &PlayerMotion| {
                    [b.position, b.velocity].map(|v| [v.x, v.y, v.z].map(f64::to_bits))
                };
                assert_eq!(
                    bits(&body),
                    bits(&read),
                    "{yard:?} seed {seed}, tick {i} after the read: {:?} against {:?}",
                    body.position,
                    read.position
                );
            }
        }
    }
}

/// A Riptide launch inside a window: the trident raised and held walking, let go on the last of
/// three client ticks heard together, and the spin after it. A window starts from the keyframe
/// before it, which the sweep moves over each tick of the charge's end, the release and the spin
/// in turn (the replay's launch, the item it holds and what its use slows are in it), from the
/// ground with the lift and swimming up in the water, and last onto the use heard alone, its tick
/// not yet ended (what the server made of it is in the record): each plays again as it went.
#[test]
fn a_window_from_a_keyframe_in_a_spin_plays_again_alike() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    // Keyframes come every `KEYFRAME_TICKS` from the first turn's, server tick 11 (loop tick 0):
    // the one of loop tick 200 is the window's, its mark at 610 opening it 400 ticks back.
    let keyframe = 200;
    let (mut turns, mut differ, mut lifted, mut swum) = (0, Vec::new(), 0, 0);
    for at in keyframe - 16..=keyframe + 13 {
        let swim = at % 2 == 1;
        let keys = if swim { FORWARD | JUMP } else { FORWARD };
        let raise = if at - 12 == keyframe {
            RaiseAlone
        } else {
            Raise
        };
        let run = Run {
            yard: if swim { Yard::Pool } else { Yard::Bare },
            seed: 71 + at as u64,
            ticks: 820,
            events: vec![
                (at - 14..at + 1, Keys(keys)),
                (at - 12..at - 11, raise),
                (at..at + 1, Launch(3, 3)),
                (610..611, Mark),
            ],
        };
        let written = record(f, &run, Kept::Channel);
        let &[(heard, lift)] = written.launched.as_slice() else {
            panic!("seed {}: {:?}", run.seed, written.launched);
        };
        (lifted, swum) = (lifted + usize::from(lift), swum + usize::from(!lift));
        let w = written
            .windows
            .iter()
            .find(|w| w.trigger_tick == 11 + 610)
            .expect("the mark's window");
        // From the release's turn to the spin's last (one of its client ticks in the first).
        let spin = heard..=heard + u64::from(launch::SPIN) - 1;
        assert!(
            w.keyframe.tick == 11 + keyframe as u64,
            "seed {}: the window starts at {}",
            run.seed,
            w.keyframe.tick
        );
        if at <= keyframe {
            assert!(
                spin.contains(&w.keyframe.tick) || at == keyframe,
                "seed {}: keyframe {} outside the spin {spin:?}",
                run.seed,
                w.keyframe.tick
            );
        }
        // A format 10 turn without mod boxes has the same bytes as this one,
        // including the launch strength. Reading it as a level shifts the whole stream.
        if at == keyframe + 1 {
            use std::io::{Read, Write};
            let file = w.to_bytes().unwrap();
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(file.as_slice())
                .read_to_end(&mut plain)
                .unwrap();
            plain[8..12].copy_from_slice(&10_u32.to_le_bytes());
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gz.write_all(&plain).unwrap();
            assert_complete_replay(f, &Window::from_bytes(&gz.finish().unwrap()).unwrap());
        }
        for a in again(f, w) {
            turns += 1;
            if !a.same() {
                differ.push(format!(
                    "seed {} (launch at {at}): {}",
                    run.seed,
                    describe(&a)
                ));
            }
        }
    }
    println!(
        "riptide windows: {turns} turns played again, {lifted} launches lifted, {swum} not, {} differ",
        differ.len()
    );
    assert!(lifted > 0 && swum > 0, "{lifted} lifted, {swum} not");
    assert_same_turns(&differ);
}

fn with_transition(bench: &mut Bench, run: impl FnOnce(&mut Hub, &TickCtx<'_>)) {
    let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
    let ctx = TickCtx {
        sea_level: 63,
        world: &mut *bench.world,
        entities: &[],
        next_entity: &mut next_entity,
        spawn: [0.5, 64.0, 0.5],
        spawn_angle: [0.0; 2],
        spawn_dimension: DIM,
        difficulty: 2,
        difficulty_locked: false,
        clock_rate: 1.0,
        tick_rate: 20.0,
        tick_frozen: false,
        tick_steps: Default::default(),
        collision: Some(&bench.f.collision),
        border: &border,
        streaming: None,
    };
    run(&mut bench.hub, &ctx);
}

/// [`Event::RespawnAfterTurn`].
fn respawn(bench: &mut Bench, to: [f64; 3]) {
    with_transition(bench, |hub, ctx| hub.respawn(0, to, None, ctx));
}

/// A respawn in the level the player is in, taken at once: the client accepts the teleport that
/// places its new player in the first turn after it. The new player has a new replay
/// (`Hub::respawn`), and a window that has the turns after it plays them again from a keyframe
/// without the old one, as they went.
#[test]
fn a_respawn_in_the_same_level_plays_again_alike() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let to = [40.5, f64::from(FLOOR), 40.5];
    let run = Run {
        yard: Yard::Bare,
        seed: 57,
        ticks: 300,
        events: vec![(200..201, RespawnAfterTurn(to)), (215..216, Mark)],
    };
    let written = record(f, &run, Kept::Channel);
    let (mut turns, mut differ) = (0, Vec::new());
    for w in &written.windows {
        for a in again(f, w) {
            turns += 1;
            if !a.same() {
                differ.push(describe(&a));
            }
        }
    }
    println!(
        "respawn windows: {} windows, {turns} turns played again, {} differ",
        written.windows.len(),
        differ.len()
    );
    assert!(turns > 0, "no window was played again");
    assert_same_turns(&differ);
}

/// A flag before a respawn in the level the player is in, and two after it: one in the respawn's
/// own tick, before any turn of the new player, and one later. The first's window ends at the
/// respawn; the later two open their own, from the keyframe of the new player's first turn. Each
/// plays again as it went.
#[test]
fn flags_on_each_side_of_a_respawn_open_their_own_windows() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let to = [40.5, f64::from(FLOOR), 40.5];
    let run = Run {
        yard: Yard::Bare,
        seed: 59,
        ticks: 300,
        events: vec![
            (190..191, Mark),
            (200..201, RespawnAfterTurn(to)),
            (200..201, MarkAfterTurn),
            (205..206, Mark),
        ],
    };
    let written = record(f, &run, Kept::Channel);
    // Server ticks are the loop's 11 later; the new player's first turn is the respawn's next.
    let (before, respawned, later) = (11 + 190, 11 + 200, 11 + 205);
    let mut windows: Vec<(u64, Vec<u64>)> = written
        .windows
        .iter()
        .map(|w| (w.keyframe.tick, w.flags.iter().map(|f| f.tick).collect()))
        .collect();
    windows.sort();
    assert_eq!(
        windows,
        [
            (windows[0].0, vec![before]),
            (respawned + 1, vec![respawned, later])
        ],
        "the windows' keyframes and flags"
    );
    let mut differ = Vec::new();
    for w in &written.windows {
        differ.extend(again(f, w).iter().filter(|a| !a.same()).map(describe));
    }
    assert_same_turns(&differ);
}

/// A player stands still beside a chunk's edge, and respawns far off when the chunks across that
/// edge are gone: the new player's body keeps its support there, which its window has, and the
/// window is complete, though the chunks beside the support's aren't loaded.
#[test]
fn a_support_kept_beside_a_chunk_gone_leaves_its_window_complete() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let (edge, to) = (
        [16.5, f64::from(FLOOR), 16.5],
        [40.5, f64::from(FLOOR), 40.5],
    );
    let run = Run {
        yard: Yard::Bare,
        seed: 61,
        ticks: 260,
        events: vec![
            (150..151, TeleportAfterTurn(edge)),
            (150..201, Keys(0)),
            (200..201, Unload(0, 0)),
            (200..201, Unload(0, 1)),
            (200..201, Unload(1, 0)),
            (200..201, RespawnAfterTurn(to)),
            (205..206, Mark),
        ],
    };
    let written = record(f, &run, Kept::Channel);
    let w = written
        .windows
        .iter()
        .find(|w| w.trigger_tick == 11 + 205)
        .expect("the mark's window");
    assert!(
        w.blocks.start.iter().any(|s| s.0 == [16, FLOOR - 1, 16]),
        "the window has no support"
    );
    assert_complete_replay(f, w);
}

/// [`Event::ChangeLevelAfterTurn`].
fn change_level(bench: &mut Bench, to: [f64; 3]) {
    with_transition(bench, |hub, ctx| {
        hub.change_level(0, to, 0.0, None, false, 0, ctx)
    });
    LEVEL.set(NETHER);
}

/// Another player, standing at `at`, whose turns the recorder keeps ([`Event::OtherTurnAfterTurn`]).
fn other_guest(f: &'static Vanilla, at: Vec3) -> crate::lan::guest::Guest {
    let (tx, _) = std::sync::mpsc::channel();
    let at = [at.x, at.y, at.z];
    let mut g = crate::lan::guest::Guest::new(
        crate::lan::Joined {
            conn: 2,
            uuid: 2,
            name: "Alice".into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(8),
            brand: "vanilla".into(),
            sender: crate::lan::PlayerSender::new(tx, std::sync::Arc::default()),
            latency: std::sync::Arc::new(std::sync::atomic::AtomicI32::new(0)),
            address: "127.0.0.1:25566".parse().unwrap(),
            expected: false,
        },
        2,
        at,
        8,
    );
    let body = PlayerMotion::new(&f.motion, Vec3::new(at[0], at[1], at[2])).unwrap();
    g.motion = Some(Box::new(body));
    let mut record = crate::lan::prediction::record::Record::default();
    record.teleported(at, false);
    g.record = Some(Box::new(record));
    g
}

/// A turn of `other`'s in the level it is in, [`DIM`]: it plays nothing, and the recorder keeps it.
fn other_turn(bench: &mut Bench, other: &mut crate::lan::guest::Guest) {
    let tick = bench.hub.ticks;
    let inputs = Turn {
        held: false,
        waiting: false,
        position: other.position,
        tolerance: 0.03,
        blatant_speed: 0.25,
    };
    let ac = bench.hub.anticheat.as_deref_mut().unwrap();
    play_turn(
        other,
        ac.recorder.as_deref_mut(),
        DIM,
        inputs,
        tick,
        &[],
        |_, _, _| Ok(()),
    );
}

/// A player changes level, a flag comes before its first turn there, and another player's turn is
/// kept in between: the flag's window is the new level's, from the keyframe of that first turn,
/// complete, and plays again as it went.
#[test]
fn a_flag_before_the_first_turn_in_a_new_level_stays_there() {
    let Some(f) = fixture() else {
        return;
    };
    use Event::*;
    let to = [40.5, f64::from(FLOOR), 40.5];
    let run = Run {
        yard: Yard::Bare,
        seed: 63,
        ticks: 260,
        events: vec![
            (200..201, ChangeLevelAfterTurn(to)),
            (200..201, MarkAfterTurn),
            (200..201, OtherTurnAfterTurn),
        ],
    };
    let written = record(f, &run, Kept::Channel);
    let changed = 11 + 200;
    let w = written
        .windows
        .iter()
        .find(|w| w.flags.iter().any(|f| f.tick == changed))
        .expect("the flag's window");
    assert_eq!(
        (w.dimension.as_str(), w.keyframe.tick),
        (NETHER, changed + 1),
        "the window's level and keyframe"
    );
    assert_complete_replay(f, w);
}
