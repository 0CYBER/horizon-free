use super::record::Record;
use super::*;
use crate::{motion::MotionWorld, world::World};

mod corpus;
mod fuzz;
mod lag_credit;
mod rejoin;
mod stealth;
mod windows;

/// Keys for each tick: 20 walking, 12 sprint-jumping, 12 strafing while turning, 6 still.
fn script() -> Vec<(u8, f32)> {
    let mut ticks = Vec::new();
    ticks.extend((0..20).map(|_| (1, 0.0)));
    ticks.extend((0..12).map(|_| (1 | 16 | 64, 0.0)));
    ticks.extend((0..12).map(|i| (1 | 4, 3.0 * i as f32)));
    ticks.extend((0..6).map(|_| (0, 36.0)));
    ticks
}

#[test]
fn replay_keyframes_keep_the_air_hover_streak() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let at = Vec3::new(20.5, 5.0, 20.5);
    let body = PlayerMotion::new(&fixture.motion, at).unwrap();
    let mut record = Record::default();
    record.teleported([at.x, at.y, at.z], false);
    let mut replay = Replay::new(&body, &record.take_restart().unwrap());
    replay.air_hover_ticks = AIR_HOVER_TICKS - 1;
    let told = ToldUse {
        using: true,
        sent: 7,
        ticks: 0,
        gap: 0,
        began: Some(3),
        clicked: false,
    };
    replay.told = Some(told);
    let mut encoded = window::codec::W::default();
    window::codec::put_replay(&mut encoded, &replay);
    let restored = window::codec::get_replay(
        &mut window::codec::R::new(&encoded.0),
        PlayerMotion::new(&fixture.motion, Vec3::ZERO).unwrap(),
    )
    .unwrap();
    assert_eq!(restored.told, Some(told));
    assert_eq!(restored.air_hover_ticks, AIR_HOVER_TICKS - 1);
}

/// A velocity the client gets on a tick of the script: whether the server sent it (`heard`),
/// whether the server excuses the ticks it is off (`excused`), and whether the client takes it.
struct Push {
    tick: usize,
    velocity: [f64; 3],
    heard: bool,
    excused: bool,
    taken: bool,
}

/// One tick of the script as the server saw it.
struct Step {
    played: Played,
    /// Every tick of this step's catch-up, `played` the last.
    every: Vec<Played>,
    over: Over,
    /// Where the client said it was, and where the replay last agreed.
    said: [f64; 3],
    agreed: [f64; 3],
}

/// The offsets of a client that walks `script` in the test scene, its moves passed through
/// `cheat` (the position it sends and stays at, from the one before and the honest one). Each
/// tick of the script is a server tick too, whose ping the client answers before its own.
fn offsets(cheat: impl Fn(Vec3, Vec3) -> Vec3, push: Option<Push>) -> Option<Vec<Played>> {
    Some(
        steps(|_, before, honest| cheat(before, honest), push)?
            .into_iter()
            .map(|s| s.played)
            .collect(),
    )
}

/// Where the client starts in the test scene and what it plays.
struct Run {
    start: Vec3,
    /// Keys and yaw for each tick.
    script: Vec<(u8, f32)>,
    pitch: f32,
    /// An elytra on.
    glider: bool,
    /// From tick `.0` on, the ticks come in a burst that the server only plays at tick `.1`,
    /// when the client accepts a teleport back to where the burst began.
    teleport: Option<(usize, usize)>,
    /// Ticks `.0 .. .1` arrive together: the server plays them all at tick `.1`, in one
    /// catch-up, as it does when its tick lags the client's.
    burst: Option<(usize, usize)>,
    /// Ticks `.0 .. .1` are never played, and the record keeps fewer than the gap: at tick `.1`
    /// the replay can't catch up and starts again ([`Replay::rebased`]) where the client is.
    gap: Option<(usize, usize)>,
    /// Blocks set in the scene after the floor.
    blocks: Vec<([i32; 3], &'static str)>,
    /// On tick `.0`, the server sends the player attributes (the server's body has no sprint
    /// modifier): `.1` as in [`Change::Attributes`], which the client takes.
    attributes: Option<(usize, Option<bool>)>,
    /// On each tick `.0`, the client handles what the server sent when it heard the client's
    /// sprint `.1`: the shared flags with that sprinting bit, and the movement speed with the
    /// sprint modifier or without ([`Change::Sprinting`], [`Change::Attributes`]).
    server_sprint: Vec<(usize, bool)>,
    /// The client ignores the sprinting flag and movement speed the server sends (a cheat that
    /// keeps its sprint through a hit).
    keep_sprint: bool,
    /// The first ticks the client is on its loading screen: it ends them without moving or
    /// sending a move.
    frozen: usize,
    /// The ticks the client uses an item (slowed to 0.2, no sprint), and those the server thinks
    /// it does.
    item_use: Option<(std::ops::Range<usize>, std::ops::Range<usize>)>,
    /// The use in `item_use` starts through a block (ServerboundUseItemOnPacket: food that
    /// plants, a brush), with no use packet.
    use_on: bool,
    /// Uses on blocks that start nothing, heard behind the one in `item_use`, before the game
    /// judges any of them.
    refused: usize,
    /// The client lets go of an item on this tick.
    released: Option<usize>,
    /// On ticks `.0` the client goes only the share `.1` of its move across, and keeps only
    /// that of its velocity, as a client slower than the replay does.
    short: Option<(std::ops::Range<usize>, f64)>,
    /// The share of a push across that the client takes (all of it, unless it cheats).
    takes: f64,
    /// The player may fly (creative, or flight given): its client toggles flight with a double
    /// jump and stops flying when it lands, and tells the server, which takes it with the tick.
    may_fly: bool,
    /// On this tick the server stops the player's flight (ClientboundPlayerAbilitiesPacket, a
    /// mod refusing it, say), which the client takes.
    grounded: Option<usize>,
    /// Slow Falling on, for the client and the server alike.
    slow_falling: bool,
}

impl Run {
    /// [`script`] on the floor.
    fn walk() -> Self {
        Self {
            start: Vec3::new(20.5, 5.0, 20.5),
            script: script(),
            pitch: 0.0,
            glider: false,
            teleport: None,
            burst: None,
            gap: None,
            blocks: Vec::new(),
            attributes: None,
            server_sprint: Vec::new(),
            keep_sprint: false,
            frozen: 0,
            item_use: None,
            use_on: false,
            refused: 0,
            released: None,
            short: None,
            takes: 1.0,
            may_fly: false,
            grounded: None,
            slow_falling: false,
        }
    }
}

/// [`offsets`], with what the check makes of each tick; `cheat` also gets the tick's index.
fn steps(cheat: impl Fn(usize, Vec3, Vec3) -> Vec3, push: Option<Push>) -> Option<Vec<Step>> {
    steps_in(Run::walk(), cheat, push)
}

/// [`steps`] for any [`Run`].
fn steps_in(
    run: Run,
    cheat: impl Fn(usize, Vec3, Vec3) -> Vec3,
    push: Option<Push>,
) -> Option<Vec<Step>> {
    let fixture = crate::test_fixtures::vanilla()?;
    let (assets, binding, resources) = (&fixture.assets, &fixture.collision, &fixture.motion);
    let mut scene = floor(fixture);
    // Put a slab on the walk to step up on.
    let slab = assets
        .registry
        .default_state("minecraft:smooth_stone_slab")
        .unwrap();
    scene.set(20, 5, 23, slab).unwrap();
    for &(at, block) in &run.blocks {
        let state = assets.registry.default_state(block).unwrap();
        scene.set(at[0], at[1], at[2], state).unwrap();
    }
    let start = run.start;
    let mut client = PlayerMotion::new(resources, start).unwrap();
    client.client_side = true;
    let mut server = PlayerMotion::new(resources, start).unwrap();
    (client.may_fly, server.may_fly) = (run.may_fly, run.may_fly);
    (client.glider, server.glider) = (run.glider, run.glider);
    (client.status.slow_falling, server.status.slow_falling) = (run.slow_falling, run.slow_falling);
    client.pitch = run.pitch;
    let mut world = |player: &mut PlayerMotion, f: &mut dyn FnMut(&mut MotionWorld)| {
        f(&mut MotionWorld {
            entities: &[],
            player,
            scene: &mut scene,
            assets,
            collision_binding: binding,
            resources,
            health: &resources.health,
            tag_items: None,
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
        })
    };
    // Settle on the floor first (or fall for a while).
    for _ in 0..10 {
        world(&mut client, &mut |w| {
            w.controlled_simulation_tick(Keys::default()).unwrap()
        });
    }
    // The start is a teleport: the client goes on from there, standing still.
    client.velocity = Vec3::ZERO;
    let at = client.position;
    let mut record = Record::default();
    record.teleported([at.x, at.y, at.z], false);
    let mut replay = Replay::new(&server, &record.take_restart().unwrap());
    let mut played = Vec::new();
    let run_teleport = run.teleport;
    let run_burst = run.burst;
    let run_gap = run.gap;
    let run_attributes = run.attributes;
    let run_frozen = run.frozen;
    let run_item_use = run.item_use;
    let mut back = start;
    for (i, (input, yaw)) in run.script.into_iter().enumerate() {
        let tick = i as u64;
        if let Some(push) = push.as_ref().filter(|p| p.tick == i) {
            let velocity = horizon_protocol::buf::LpVec3::quantize(push.velocity);
            if push.heard {
                record.changed(tick, Change::Velocity(velocity));
            }
            if push.taken {
                let t = run.takes;
                client.velocity = Vec3::new(velocity[0] * t, velocity[1], velocity[2] * t);
            }
        }
        if let Some((_, sprint)) = run_attributes.filter(|&(at, _)| at == i) {
            record.changed(tick, Change::Attributes { sprint });
            if let Some(kept) = sprint {
                client.set_sprint_modifier(kept).unwrap();
            }
        }
        for &(_, sprint) in run.server_sprint.iter().filter(|&&(at, _)| at == i) {
            record.changed(tick, Change::Sprinting(sprint));
            record.changed(
                tick,
                Change::Attributes {
                    sprint: Some(sprint),
                },
            );
            if !run.keep_sprint {
                client.sprinting = sprint;
                client.set_sprint_modifier(sprint).unwrap();
            }
        }
        if run.grounded == Some(i) {
            (client.flying, server.flying) = (false, false);
            record.changed(tick, Change::Abilities);
        }
        record.pong(tick, tick);
        let before = client.position;
        if run_teleport.is_some_and(|(burst, _)| burst == i) {
            back = before;
        }
        client.yaw = yaw;
        if let Some((ref on_client, ref on_server)) = run_item_use {
            let speed = |r: &std::ops::Range<usize>| r.contains(&i).then_some(0.2);
            (client.item_use_speed, server.item_use_speed) = (speed(on_client), speed(on_server));
            (client.item_use_slows_sprint, server.item_use_slows_sprint) =
                (on_client.contains(&i), on_server.contains(&i));
            if on_client.start == i {
                if run.use_on {
                    record.block_used(i as i32);
                } else {
                    record.used(i as i32);
                }
                let refused = || (1000..).take(run.refused);
                refused().for_each(|s| record.block_used(s));
                record.judged(i as i32, Some((0.2, true)));
                refused().for_each(|s| record.judged(s, None));
            }
        }
        if run.released == Some(i) {
            record.released();
        }
        if i >= run_frozen {
            world(&mut client, &mut |w| {
                w.controlled_simulation_tick(keys(input)).unwrap()
            });
            if let Some((_, share)) = run.short.as_ref().filter(|(at, _)| at.contains(&i)) {
                let to = client.position;
                client.position.x = before.x + (to.x - before.x) * share;
                client.position.z = before.z + (to.z - before.z) * share;
                client.velocity.x *= share;
                client.velocity.z *= share;
            }
            client.position = cheat(i, before, client.position);
            // ServerboundPlayerAbilitiesPacket, heard before the tick's end.
            server.flying = client.flying;
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((yaw, run.pitch)), ground);
        }
        let p = client.position;
        record.tick_end(input, client.sprinting);
        // A burst: the server hears these ticks now and plays them together at the last one.
        if run_burst.is_some_and(|(from, to)| (from..to).contains(&i)) {
            continue;
        }
        if run_gap.is_some_and(|(from, to)| (from..to).contains(&i)) {
            continue;
        }
        let mut run = |body: &mut PlayerMotion, keys, sprinting| {
            let mut result = Ok(());
            world(body, &mut |w| result = w.replayed_tick(keys, sprinting));
            result
        };
        if run_teleport.is_some_and(|(burst, at)| (burst..at).contains(&i)) {
            continue;
        }
        if run_teleport.is_some_and(|(_, at)| at == i) {
            record.teleported([back.x, back.y, back.z], false);
            (client.position, client.velocity) = (back, Vec3::ZERO);
            let restart = record.take_restart().unwrap();
            assert!(replay.finish(&record, &server, &restart, &mut run));
            replay.restart(&restart);
        }
        if run_gap.is_some_and(|(_, to)| to == i) {
            assert!(replay.catch_up(&record, &server, 0.03, &mut run).is_none());
            replay = Replay::rebased(&server, [p.x, p.y, p.z], &record);
            continue;
        }
        let from = replay.played();
        let over = replay.catch_up(&record, &server, 0.03, run).unwrap();
        let new = (replay.played() - from) as usize;
        if over.ticks > 0 && push.as_ref().is_some_and(|p| p.excused) {
            replay.excuse();
        }
        played.push(Step {
            played: *replay.ticks.back().unwrap(),
            every: replay
                .ticks
                .range(replay.ticks.len() - new..)
                .copied()
                .collect(),
            over,
            said: [p.x, p.y, p.z],
            agreed: replay.agreed(),
        });
    }
    Some(played)
}

#[test]
fn blatant_setback_keeps_the_position_before_the_flagged_tick() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let start = [20.5, 5.0, 20.5];
    let trusted = [20.625, 5.0, 20.5];
    let reported = [20.875, 5.0, 20.5];
    let body = PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
    let mut record = Record::default();
    record.teleported(start, false);
    let restart = record.take_restart().unwrap();
    let mut replay = Replay::new(&body, &restart);
    record.moved(Some(trusted), None, 1);
    record.tick_end(1, false);
    record.moved(Some(reported), None, 1);
    record.tick_end(1, false);

    // A simplified model that agrees with the first normal step but misses the second.
    // General Prediction is off, and Blatant still needs its own pre-flag position.
    let over = replay
        .catch_up_with(&record, &body, f64::INFINITY, 0.25, |body, _, _| {
            body.ground.on_ground = true;
            body.position.x = trusted[0];
            Ok(())
        })
        .unwrap();
    assert_eq!(over.gross, 1);
    assert_eq!(over.gross_from, Some(trusted));
    assert_eq!(replay.blatant_boundary(), Some(MoveBoundary::Report(1)));
    assert_eq!(replay.agreed(), reported);
}

/// A mod-held pose on the server's body (`EntityRef::set_pose` with `hold`) is not the
/// client's: a fresh replay starts from the client's own pose prediction, so it must not
/// carry the hold `Replay::new` copied (`update_player_pose` would keep it every tick).
#[test]
fn a_replay_does_not_carry_the_servers_held_pose() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let start = [20.5, 5.0, 20.5];
    let mut body =
        PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
    body.set_held_pose(crate::pose::Pose::Swimming, true)
        .unwrap();
    assert!(body.held_pose);
    let mut record = Record::default();
    record.teleported(start, false);
    let restart = record.take_restart().unwrap();
    let replay = Replay::new(&body, &restart);
    assert!(
        !replay.body.held_pose,
        "the replay follows the client's own pose, not the server's hold"
    );
    assert!(body.held_pose, "the authoritative body keeps its hold");
}

/// A lag spike's backlog: ticks the client ended while a second or more of the server's pings
/// behind are heard and played at once. Off the replay (what the server sent meanwhile reached
/// the client late), they count for nothing, the blatant check's included. Once the client is
/// caught up, a tick off counts again; and a client that falls that far behind a tick at a time,
/// over and over, is judged again once its credit is spent.
#[test]
fn a_backlog_heard_at_once_counts_only_once_the_credit_is_spent() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let start = [20.5, 5.0, 20.5];
    let body = PlayerMotion::new(&fixture.motion, Vec3::new(start[0], start[1], start[2])).unwrap();
    let mut record = Record::default();
    record.teleported(start, false);
    let restart = record.take_restart().unwrap();
    let mut replay = Replay::new(&body, &restart);
    // The replay stands still on the ground; the client moves 0.6 blocks a tick across.
    let model = |body: &mut PlayerMotion, _: Keys, _: bool| {
        body.ground.on_ground = true;
        Ok(())
    };
    let mut x = start[0];
    let mut step = |record: &mut Record| {
        x += 0.6;
        record.moved(Some([x, start[1], start[2]]), None, 1);
        record.tick_end(1, false);
    };
    // The server pings each tick; the client answered the first, then nothing for 30 ticks.
    record.pinged(1);
    assert!(record.pong(1, 1));
    for tick in 2..=31 {
        record.pinged(tick);
    }
    for _ in 0..3 {
        step(&mut record);
    }
    let over = replay
        .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
        .unwrap();
    assert_eq!((over.ticks, over.gross), (0, 0), "the backlog: {over:?}");
    // Caught up: the same move counts, once the ticks the last excuse covers are spent.
    assert!(record.pong(31, 31));
    let first = (0..=usize::from(DRIFT)).find(|_| {
        step(&mut record);
        let over = replay
            .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
            .unwrap();
        over.gross > 0
    });
    assert!(first.is_some(), "caught up, the moves count again");
    // One tick in thirty heard 25 pings behind, caught up the tick after: each such tick and
    // the ticks its excuse covers are paid from the credit, which ticks off the replay never
    // earn back. Once it is spent (200 ticks at most), every tick counts.
    let mut sent = 31;
    let counted: Vec<usize> = (0..400)
        .filter(|i| {
            if i % 30 == 0 {
                for _ in 0..25 {
                    sent += 1;
                    record.pinged(sent);
                }
            } else if i % 30 == 1 {
                assert!(record.pong(sent, sent));
            }
            step(&mut record);
            let over = replay
                .catch_up_with(&record, &body, f64::INFINITY, 0.25, model)
                .unwrap();
            over.gross > 0
        })
        .collect();
    let first = counted.first().copied();
    let most = (LAG_CREDIT / LAG_COST) as usize;
    assert!(first.is_some_and(|first| first < most), "{first:?}");
    assert_eq!(
        counted.len(),
        400 - first.unwrap(),
        "every tick after the credit counts"
    );
}

/// A stone floor with its top at y 5 and air over it.
fn floor(fixture: &crate::test_fixtures::Vanilla) -> World {
    let assets = &fixture.assets;
    let mut scene = World::test_scene(assets, &fixture.render, 2).unwrap();
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let air = assets.registry.default_state("minecraft:air").unwrap();
    for x in 10..=30 {
        for z in 10..=40 {
            scene.set(x, 4, z, stone).unwrap();
            for y in 5..=12 {
                scene.set(x, y, z, air).unwrap();
            }
        }
    }
    scene
}

/// `f` on `player` in `scene`: one tick of the client's body, or of the replay's.
fn within<R>(
    fixture: &crate::test_fixtures::Vanilla,
    scene: &mut World,
    player: &mut PlayerMotion,
    f: impl FnOnce(&mut MotionWorld) -> R,
) -> R {
    let resources = &fixture.motion;
    f(&mut MotionWorld {
        entities: &[],
        player,
        scene,
        assets: &fixture.assets,
        collision_binding: &fixture.collision,
        resources,
        health: &resources.health,
        tag_items: None,
        block_registries: None,
        loop_context: crate::test_resources::server_loop_context(),
        damage_hooks: &crate::health::DamageHooks::NONE,
    })
}

fn initial_replay(
    fixture: &crate::test_fixtures::Vanilla,
    start: Vec3,
) -> (PlayerMotion, PlayerMotion, Record, Replay) {
    let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
    client.client_side = true;
    let server = PlayerMotion::new(&fixture.motion, start).unwrap();
    let mut record = Record::default();
    record.teleported([start.x, start.y, start.z], false);
    let replay = Replay::new(&server, &record.take_restart().unwrap());
    (client, server, record, replay)
}

/// A knockback the server sent after a teleport and before it heard the client accept it (an
/// explosion right after a setback or a `/home`): the client takes the teleport first, then the
/// knockback, and flies from where the teleport put it. The replay does the same.
#[test]
fn a_knockback_sent_before_a_teleports_accept_is_played_after_it() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 5.0, 12.5);
    let (mut client, server, mut record, mut replay) = initial_replay(fixture, start);
    let (to, knockback) = (Vec3::new(20.5, 5.0, 30.5), [0.9, 0.5, -0.4]);
    let mut highest = 0.0_f64;
    for tick in 0..30u64 {
        // The server: the teleport on tick 10, the knockback on tick 11.
        if tick == 10 {
            record.changed(tick, Change::Teleport);
        }
        if tick == 11 {
            record.changed(tick, Change::Knockback(knockback));
        }
        record.pinged(tick);
        // The client handles a server tick three ticks after it: the server hears it accept the
        // teleport on tick 13, after it sent the knockback.
        if let Some(handled) = tick.checked_sub(3) {
            if handled == 10 {
                (client.position, client.velocity) = (to, Vec3::ZERO);
                record.teleported([to.x, to.y, to.z], false);
                let restart = record.take_restart().unwrap();
                assert!(
                    replay.finish(&record, &server, &restart, |b, keys, sprinting| {
                        within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                    })
                );
                replay.restart(&restart);
            }
            if handled == 11 {
                let knockback = Vec3::new(knockback[0], knockback[1], knockback[2]);
                client.velocity = client.velocity.add_vector(knockback);
            }
            assert!(record.pong(handled, tick));
        }
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(1)).unwrap()
        });
        let p = client.position;
        highest = highest.max(p.y - to.y);
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(1, client.sprinting);
        let over = replay
            .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            })
            .unwrap();
        let played = replay.ticks.back().unwrap().describe();
        assert_eq!(over, Over::default(), "tick {tick}: {played}");
    }
    assert!(highest > 0.5, "the knockback threw the client {highest} up");
}

/// Jump Boost given and taken away again two server ticks later, with the client three ticks
/// behind: it jumps with the effect on the two ticks between its handling of the two. The
/// replay took the server's effects as they were by then, without it, and jumped lower than
/// the client (the fuzzer's seed 55 at 50000 steps: Slow Falling a tick early, a landing late
/// and a jump missed, 0.41 off and gross). Whenever the two come, every tick is exact.
#[test]
fn effects_changed_twice_on_the_way_to_the_client_are_each_played_as_sent() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    for given in 8..22u64 {
        let mut scene = floor(fixture);
        let start = Vec3::new(20.5, 5.0, 12.5);
        let (mut client, mut server, mut record, mut replay) = initial_replay(fixture, start);
        for tick in 0..40u64 {
            for (at, boost) in [(given, Some(1)), (given + 2, None)] {
                if tick == at {
                    server.status.jump_boost = boost;
                    record.changed(tick, Change::Effects);
                    record.wore(Worn::Effects(server.status.clone()));
                }
                if tick == at + 3 {
                    client.status.jump_boost = boost;
                }
            }
            record.pinged(tick);
            if let Some(handled) = tick.checked_sub(3) {
                assert!(record.pong(handled, tick));
            }
            // Forward and jump held.
            within(fixture, &mut scene, &mut client, |w| {
                w.controlled_simulation_tick(keys(17)).unwrap()
            });
            let p = client.position;
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(17, client.sprinting);
            let over = replay
                .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                    within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
                })
                .unwrap();
            let played = replay.ticks.back().unwrap();
            assert!(
                over == Over::default() && played.offset <= EXACT,
                "given on tick {given}, tick {tick}: {}",
                played.describe()
            );
        }
    }
}

/// A potion drunk as a ride ends: the dismount's teleport goes out on tick 10 and Speed II's
/// modifier on tick 12; the client, three ticks behind, accepts the teleport on tick 13 and
/// has the speed from tick 15. The game keeps no replay through a ride and makes one at the
/// accept from the server's copy of the player, which has the speed by then: it walked the two
/// ticks between faster than the client did, and they counted.
#[test]
fn attributes_sent_before_a_teleports_accept_are_played_once_the_client_has_them() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let (start, to) = (Vec3::new(20.5, 5.0, 12.5), Vec3::new(20.5, 5.0, 20.5));
    let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
    client.client_side = true;
    let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
    let mut record = Record::default();
    record.start(Worn::Attributes(Box::new(server.attributes.clone())));
    let mut replay = None::<Replay>;
    for tick in 0..30u64 {
        // The server: the teleport on tick 10, the attributes with Speed II's modifier on
        // tick 12.
        if tick == 10 {
            record.changed(tick, Change::Teleport);
        }
        if tick == 12 {
            let (speed, id) = ("minecraft:movement_speed", "minecraft:effect.speed");
            server
                .set_modifier(speed, id, 0.4, "add_multiplied_total", true)
                .unwrap();
            let sprint = Some(false);
            record.changed(tick, Change::Attributes { sprint });
            record.wore(Worn::Attributes(Box::new(server.attributes.clone())));
        }
        record.pinged(tick);
        if let Some(handled) = tick.checked_sub(3) {
            if handled == 10 {
                (client.position, client.velocity) = (to, Vec3::ZERO);
                record.teleported([to.x, to.y, to.z], false);
                let restart = record.take_restart().unwrap();
                // As the game makes the replay at a teleport it kept none up to
                // (Game::guest_replay).
                let mut new = Replay::new(&server, &restart).dressed(&record);
                new.restart(&restart);
                replay = Some(new);
            }
            if handled == 12 {
                client.attributes = server.attributes.clone();
            }
            assert!(record.pong(handled, tick));
        }
        // It walks on from where the teleport put it.
        let input = u8::from(replay.is_some());
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(input)).unwrap()
        });
        let p = client.position;
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(input, client.sprinting);
        let Some(replay) = replay.as_mut() else {
            continue;
        };
        let over = replay
            .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            })
            .unwrap();
        let played = replay.ticks.back().unwrap();
        assert!(
            over == Over::default() && played.offset <= EXACT,
            "tick {tick}: {}",
            played.describe()
        );
    }
    assert!(client.position.z > to.z + 2.0, "the client walked on");
}

/// The teleports of `teleport` (the tick, where to, and a knockback sent right after it) on a
/// client that holds no key: each tick's `Over`, and the client at each tick's end.
fn teleported_about(
    fixture: &crate::test_fixtures::Vanilla,
    scene: &mut World,
    start: Vec3,
    teleport: impl Fn(u64, &PlayerMotion) -> Option<(Vec3, Option<[f64; 3]>)>,
) -> Vec<(Over, PlayerMotion)> {
    let (mut client, server, mut record, mut replay) = initial_replay(fixture, start);
    let mut ticks = Vec::new();
    for tick in 0..60u64 {
        let teleport = teleport(tick, &client);
        if let Some((_, knockback)) = teleport {
            record.changed(tick, Change::Teleport);
            if let Some(knockback) = knockback {
                record.changed(tick, Change::Knockback(knockback));
            }
        }
        record.pinged(tick);
        if let Some((to, knockback)) = teleport {
            // The client keeps where it stood and what it fell (handleMovePlayer moves it only).
            let k = knockback.unwrap_or_default();
            (client.position, client.velocity) = (to, Vec3::new(k[0], k[1], k[2]));
            record.teleported([to.x, to.y, to.z], false);
        }
        assert!(record.pong(tick, tick));
        within(fixture, scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(0)).unwrap()
        });
        let p = client.position;
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(0, false);
        let mut run = |b: &mut PlayerMotion, keys, sprinting| {
            within(fixture, scene, b, |w| w.replayed_tick(keys, sprinting))
        };
        if let Some(restart) = record.take_restart() {
            // As the game starts the replay again at a teleport (Game::guest_replay).
            assert!(replay.finish(&record, &server, &restart, &mut run));
            replay.restart(&restart);
        }
        let over = replay.catch_up(&record, &server, 0.03, &mut run).unwrap();
        ticks.push((over, client.clone()));
    }
    ticks
}

/// A client that fell 2.5 blocks or more lands on powder snow, and it keeps what it fell through
/// a teleport: teleported over powder snow in a fall, it lands on it where one that hadn't
/// fallen sinks in.
#[test]
fn a_fall_kept_through_a_teleport_lands_on_the_powder_snow_under_it() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let snow = fixture
        .assets
        .registry
        .default_state("minecraft:powder_snow");
    for x in 19..=21 {
        for z in 29..=31 {
            scene.set(x, 5, z, snow.unwrap()).unwrap();
        }
    }
    let over = Vec3::new(20.5, 6.2, 30.5);
    let ticks = teleported_about(fixture, &mut scene, Vec3::new(20.5, 11.5, 12.5), |_, c| {
        (c.fall_distance > 3.0 && c.position.z < 20.0).then_some((over, None))
    });
    for (tick, (over, client)) in ticks.iter().enumerate() {
        assert_eq!(*over, Over::default(), "tick {tick}: {:?}", client.position);
    }
    let landed = |(_, c): &(Over, PlayerMotion)| c.ground.on_ground && c.position.y > 5.89;
    assert!(
        ticks.iter().any(landed),
        "the client never stood on the snow"
    );
}

/// A client keeps the ground it stood on through a teleport. Thrown by a knockback that came
/// with the teleport, with no key held, its first tick lands the same from the ground or not:
/// the ground's friction on what it was thrown with shows in the tick after.
#[test]
fn the_ground_kept_through_a_teleport_slows_a_throw_that_came_with_it() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let to = Vec3::new(20.5, 5.0, 30.5);
    let ticks = teleported_about(
        fixture,
        &mut scene,
        Vec3::new(20.5, 5.0, 12.5),
        |tick, _| (tick == 8).then_some((to, Some([0.6, 0.4, 0.0]))),
    );
    for (tick, (over, client)) in ticks.iter().enumerate() {
        assert_eq!(*over, Over::default(), "tick {tick}: {:?}", client.position);
    }
    // The throw of 0.6 a tick, after the ground's friction (0.6 by 0.91) and not the air's.
    let moved = ticks[9].1.position.x - ticks[8].1.position.x;
    assert!((moved - 0.6 * 0.6 * 0.91).abs() < 0.01, "moved {moved}");
}

/// A teleport accepted in a stall longer than the record keeps: the ticks before it can't be
/// played, so the wait after the client's last jump, which it keeps through the teleport, isn't
/// known. A client holding the jump key waits it out on the ground; the replay that starts at the
/// teleport is excused, and tries the jump both ways.
#[test]
fn a_jump_wait_kept_through_a_teleport_in_a_long_stall_is_not_flagged() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 5.0, 12.5);
    let (mut client, server, mut record, mut replay) = initial_replay(fixture, start);
    let (mut teleported, mut waited, mut highest) = (false, 0, 0.0_f64);
    for tick in 0..90u64 {
        // Forward, and from the stall on the jump key too.
        let input = if tick < 10 { 1 } else { 17 };
        // Two ticks after a jump, the server's teleport brings the client back to the start.
        let teleport = !teleported && tick >= 40 && client.no_jump_delay == 8;
        if teleport {
            record.changed(tick, Change::Teleport);
        }
        record.pinged(tick);
        if teleport {
            teleported = true;
            (client.position, client.velocity) = (start, Vec3::ZERO);
            record.teleported([start.x, start.y, start.z], false);
        }
        assert!(record.pong(tick, tick));
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(input)).unwrap()
        });
        let p = client.position;
        if teleported {
            waited += u32::from(client.ground.on_ground && client.no_jump_delay > 0);
            highest = highest.max(p.y - start.y);
        }
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(input, client.sprinting);
        // The stall: ticks 10 to 59 are heard together, more of them than the record keeps.
        if (10..60).contains(&tick) {
            continue;
        }
        if let Some(restart) = record.take_restart() {
            // As the game starts the replay again at a teleport (Game::guest_replay).
            let finished = replay.finish(&record, &server, &restart, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            });
            assert!(!finished, "the ticks before the teleport are still kept");
            let excused = replay.excused();
            replay = Replay::new(&server, &restart);
            replay.restart(&restart);
            if excused {
                replay.excuse();
            }
        }
        let caught_up = replay.catch_up(&record, &server, 0.03, |b, keys, sprinting| {
            within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
        });
        let played = replay.ticks.back().unwrap().describe();
        assert_eq!(caught_up, Some(Over::default()), "tick {tick}: {played}");
    }
    assert!(
        teleported && waited >= 3,
        "the client waited {waited} ticks"
    );
    assert!(
        highest > 1.0,
        "the client jumped {highest} high after its wait"
    );
}

/// A stall longer than the record keeps: the replay starts again from the record's present. A
/// knockback the server sent just before, which the client hadn't handled yet, reaches it after
/// the replay's moves agree with it again, and the replay takes it then too.
#[test]
fn a_knockback_not_yet_handled_is_played_after_the_replay_starts_again() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 5.0, 12.5);
    let (mut client, server, mut record, mut replay) = initial_replay(fixture, start);
    let knockback = [0.9, 0.5, -0.4];
    let mut highest = 0.0_f64;
    for tick in 0..90u64 {
        // The knockback goes out on the last tick of the stall.
        if tick == 59 {
            record.changed(tick, Change::Knockback(knockback));
        }
        record.pinged(tick);
        // The client handles a server tick sixteen ticks after it.
        if let Some(handled) = tick.checked_sub(16) {
            if handled == 59 {
                let knockback = Vec3::new(knockback[0], knockback[1], knockback[2]);
                client.velocity = client.velocity.add_vector(knockback);
            }
            assert!(record.pong(handled, tick));
        }
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(1)).unwrap()
        });
        let p = client.position;
        highest = highest.max(p.y - start.y);
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
        record.tick_end(1, client.sprinting);
        // The stall: ticks 10 to 59 are heard together, more of them than the record keeps.
        if (10..60).contains(&tick) {
            continue;
        }
        let caught_up = replay.catch_up(&record, &server, 0.03, |b, keys, sprinting| {
            within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
        });
        let Some(over) = caught_up else {
            assert_eq!(tick, 60);
            replay = Replay::rebased(&server, [p.x, p.y, p.z], &record);
            continue;
        };
        let played = replay.ticks.back().unwrap().describe();
        assert_eq!(over, Over::default(), "tick {tick}: {played}");
    }
    assert!(highest > 0.5, "the knockback threw the client {highest} up");
}

/// A glide that lands: the server ends it when it hears the landing, and its flag reaches the
/// client some ticks later. Until then the client glides on along the ground, without the
/// ground's friction (a vanilla client ends no glide of its own), and so does the replay.
#[test]
fn a_landed_glide_goes_on_until_the_servers_flag_reaches_the_client() {
    let Some(fixture) = crate::test_fixtures::vanilla() else {
        return;
    };
    let mut scene = floor(fixture);
    let start = Vec3::new(20.5, 10.0, 12.5);
    let mut client = PlayerMotion::new(&fixture.motion, start).unwrap();
    (client.client_side, client.server_owns_glide) = (true, true);
    let mut server = PlayerMotion::new(&fixture.motion, start).unwrap();
    (client.glider, server.glider) = (true, true);
    client.pitch = 12.0;
    let mut record = Record::default();
    record.teleported([start.x, start.y, start.z], false);
    let mut replay = Replay::new(&server, &record.take_restart().unwrap());
    // The server's flag for the glide, the server tick it ended it on, and the ticks the client
    // slid along the floor still gliding.
    let (mut gliding, mut ended, mut slid) = (false, None::<u64>, 0);
    for tick in 0..60u64 {
        // The flag goes out with the data of the tick after the one that ended the glide.
        if ended.is_some_and(|ended| tick == ended + 1) {
            record.changed(tick, Change::Gliding(false));
        }
        record.pinged(tick);
        // The client handles a server tick four ticks after it.
        if let Some(handled) = tick.checked_sub(4) {
            if ended.is_some_and(|ended| handled == ended + 1) {
                client.fall_flying = false;
            }
            assert!(record.pong(handled, tick));
        }
        // A jump in the fall starts the glide; forward all along.
        let input = if tick == 2 { 1 | 16 } else { 1 };
        let (before, landed) = (client.position, client.ground.on_ground);
        within(fixture, &mut scene, &mut client, |w| {
            w.controlled_simulation_tick(keys(input)).unwrap()
        });
        let p = client.position;
        slid += u32::from(landed && client.fall_flying && p.z - before.z > 0.3);
        let ground = u8::from(client.ground.on_ground);
        record.moved(Some([p.x, p.y, p.z]), Some((0.0, client.pitch)), ground);
        record.tick_end(input, client.sprinting);
        // ServerboundPlayerCommandPacket START_FALL_FLYING, and Player.updateFallFlying.
        if client.fall_flying && !gliding && ended.is_none() {
            gliding = true;
            record.changed(tick, Change::Gliding(true));
        } else if gliding && client.ground.on_ground {
            (gliding, ended) = (false, Some(tick));
        }
        server.fall_flying = gliding;
        let over = replay
            .catch_up(&record, &server, 0.03, |b, keys, sprinting| {
                within(fixture, &mut scene, b, |w| w.replayed_tick(keys, sprinting))
            })
            .unwrap();
        let played = replay.ticks.back().unwrap().describe();
        assert_eq!(over, Over::default(), "tick {tick}: {played}");
    }
    assert!(ended.is_some(), "the glide landed");
    assert!(slid >= 3, "the client slid {slid} ticks along the floor");
}

/// A client still loading the level (#5849) neither moves nor sends a move, while the replay
/// falls from where it joined: those ticks are over, but none with a move, which is what lets
/// the server excuse them. Its first move after them counts as any other.
#[test]
#[ignore = "daily"]
fn a_client_on_its_loading_screen_is_over_without_a_move() {
    let run = Run {
        start: Vec3::new(20.5, 12.0, 20.5),
        script: vec![(0, 0.0); 20],
        frozen: 7,
        ..Run::walk()
    };
    let Some(steps) = steps_in(run, |_, _, honest| honest, None) else {
        return;
    };
    let (frozen, after) = steps.split_at(7);
    assert!(frozen.iter().any(|s| s.over.ticks > 0), "the replay falls");
    assert!(frozen.iter().all(|s| !s.over.moved));
    assert!(after.iter().all(|s| s.over.ticks == 0 || s.over.moved));
}

/// Walking forward the whole script.
/// The ticks of `run` that counted, `cheat` moving the client on top of it.
fn counted_ticks(
    run: Run,
    cheat: impl Fn(usize, Vec3, Vec3) -> Vec3,
    push: Option<Push>,
) -> Option<Vec<usize>> {
    let steps = steps_in(run, cheat, push)?;
    Some(
        (0..steps.len())
            .filter(|&i| steps[i].over.ticks > 0 || steps[i].over.gross > 0)
            .collect(),
    )
}

/// A client that goes the way the replay does, but less far or not at all, is never counted:
/// walking, sneaking, sprinting and backing off on the ground.
#[test]
fn a_move_shorter_than_the_replays_is_not_counted() {
    let keys = [1, 1 | 32, 1 | 64, 2, 4];
    for (keys, share) in keys
        .into_iter()
        .flat_map(|k| [0.0, 0.2, 0.5].map(|share| (k, share)))
    {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 16.5),
            script: vec![(keys, 0.0); 40],
            short: Some((10..40, share)),
            ..Run::walk()
        };
        let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
            return;
        };
        assert_eq!(counted, [0usize; 0], "keys {keys}, share {share}");
    }
}

/// A client that takes none, half or nine tenths of a knockback across, and all of its
/// lift, moves less than the replay all the way: that still counts.
#[test]
fn a_knockback_taken_short_still_counts() {
    for takes in [0.0, 0.5, 0.9] {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 16.5),
            script: vec![(0, 0.0); 50],
            takes,
            ..Run::walk()
        };
        let push = Push {
            tick: 10,
            velocity: [0.0, 0.4, 0.6],
            heard: true,
            taken: true,
            excused: false,
        };
        let Some(counted) = counted_ticks(run, |_, _, honest| honest, Some(push)) else {
            return;
        };
        assert!(counted.contains(&10), "takes {takes}: {counted:?}");
    }
}

/// A sprint-jump that stops dead for a tick in the air, to drop its momentum, and then backs
/// off counts.
#[test]
fn a_stop_and_turn_in_the_air_counts() {
    let mut script = vec![(1 | 64, 0.0); 12];
    script.push((1 | 16 | 64, 0.0));
    script.extend([(1 | 64, 0.0); 3]);
    script.extend([(2, 0.0); 14]);
    let run = Run {
        start: Vec3::new(25.5, 5.0, 11.5),
        script,
        short: Some((16..17, 0.0)),
        ..Run::walk()
    };
    let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
        return;
    };
    // The tick after may take the client's velocity ([`Replay::meet`]): the stop counts.
    assert!(counted.contains(&16), "{counted:?}");
}

/// A sprint that stops dead for a tick and backs off: counted on ice, which would carry it
/// on, and not on stone.
#[test]
fn a_stop_and_turn_on_ice_counts() {
    for (ground, counts) in [("minecraft:ice", true), ("minecraft:stone", false)] {
        let mut script = vec![(1 | 64, 0.0); 20];
        script.extend([(2, 0.0); 14]);
        let blocks = (24..=26)
            .flat_map(|x| (10..=30).map(move |z| ([x, 4, z], ground)))
            .collect();
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script,
            blocks,
            short: Some((20..21, 0.0)),
            ..Run::walk()
        };
        let Some(counted) = counted_ticks(run, |_, _, honest| honest, None) else {
            return;
        };
        assert_eq!(counted.contains(&20), counts, "{ground}: {counted:?}");
    }
}

/// Stopping dead in a knockback's flight counts; a second after landing, standing still is
/// forgiven again.
#[test]
fn a_move_cut_short_right_after_a_hit_counts() {
    for (stop, lift, counts) in [(13, 0.4, true), (12, 0.0, true), (45, 0.4, false)] {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script: vec![(1, 0.0); 60],
            short: Some((stop..60, 0.0)),
            ..Run::walk()
        };
        let push = Push {
            tick: 10,
            velocity: [0.0, lift, -0.6],
            heard: true,
            taken: true,
            excused: false,
        };
        let Some(counted) = counted_ticks(run, |_, _, honest| honest, Some(push)) else {
            return;
        };
        assert_eq!(
            counted.contains(&stop),
            counts,
            "stop at {stop}: {counted:?}"
        );
    }
}

/// A sneaking client stops at an edge, as the replay does; one that says it sneaks and walks
/// on past it counts.
#[test]
fn sneaking_stops_at_an_edge() {
    let run = || Run {
        start: Vec3::new(20.5, 5.0, 39.5),
        script: vec![(1 | 32, 0.0); 40],
        ..Run::walk()
    };
    let Some(counted) = counted_ticks(run(), |_, _, honest| honest, None) else {
        return;
    };
    assert_eq!(counted, [0usize; 0]);
    let walks_on = |i: usize, before: Vec3, honest: Vec3| match i {
        0..25 => honest,
        _ => Vec3::new(before.x, before.y, before.z + 0.065),
    };
    let counted = counted_ticks(run(), walks_on, None).unwrap();
    assert!(counted.len() > 10, "{counted:?}");
}

/// A hundred ticks of standing with the key held save up nothing: neither a leap nor the
/// speed of a walk under way.
#[test]
fn short_ticks_save_nothing_up() {
    for leap in [0.216, 0.6, 2.0] {
        let run = Run {
            start: Vec3::new(25.5, 5.0, 11.5),
            script: vec![(1, 0.0); 115],
            short: Some((5..105, 0.0)),
            ..Run::walk()
        };
        let cheat = move |i: usize, before: Vec3, honest: Vec3| match i {
            105 => Vec3::new(before.x, before.y, before.z + leap),
            _ => honest,
        };
        let Some(counted) = counted_ticks(run, cheat, None) else {
            return;
        };
        assert_eq!(counted.first(), Some(&105), "leap {leap}: {counted:?}");
    }
}

/// Short ticks among too long ones: only the long ones count.
#[test]
fn a_long_tick_among_short_ones_counts() {
    let run = Run {
        start: Vec3::new(25.5, 5.0, 11.5),
        script: vec![(1, 0.0); 50],
        short: Some((5..50, 0.3)),
        ..Run::walk()
    };
    let cheat = |i: usize, _: Vec3, honest: Vec3| match i {
        20 | 35 => Vec3::new(honest.x, honest.y, honest.z + 0.3),
        _ => honest,
    };
    let Some(counted) = counted_ticks(run, cheat, None) else {
        return;
    };
    assert!(
        counted.contains(&20) && counted.contains(&35),
        "{counted:?}"
    );
    assert!(
        counted.iter().all(|i| [20, 21, 35, 36].contains(i)),
        "{counted:?}"
    );
}

include!("tests/movement.rs");
include!("tests/flight_and_reach.rs");
