//! A player in a geyser through the packet bench (prediction_packets_tests.rs): its own copy of
//! the geyser throws it up, late, and the server's movement prediction does the same.
use super::Game;
use super::prediction_packets_tests::*;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::registry::BlockStateId;

/// The cell the geysers of these tests stand in, across.
const CELL: i32 = 24;

/// A shaft of `water` blocks of water in the floor, over a potent sulfur block.
#[derive(Clone, Copy, Debug)]
struct Shaft {
    x: i32,
    water: i32,
}

impl Shaft {
    fn sulfur(self) -> [i32; 3] {
        [self.x, FLOOR - 1 - self.water, CELL]
    }

    /// The column by hand: from the block on the sulfur, six blocks for each of water.
    fn column(self) -> Aabb {
        let [x, y, z] = self.sulfur().map(f64::from);
        let top = y + 1.0 + f64::from(6 * self.water);
        Aabb::new(Vec3::new(x, y + 1.0, z), Vec3::new(x + 1.0, top, z + 1.0))
    }

    /// The upward speed from which it no longer pushes, by hand.
    fn limit(self) -> f64 {
        [0.4, 0.5, 0.6, 0.7][self.water as usize - 1]
    }
}

/// When a client's own geysers push it: after its move, as vanilla's block entities tick, or
/// before it and after the server's packets, as Horizon's do.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Order {
    Vanilla,
    Horizon,
}

/// What a client by the shafts does, and what the server does to them.
#[derive(Clone, Copy)]
struct Scene<'a> {
    shafts: &'a [Shaft],
    /// How far east of the middle of the first shaft the client starts.
    aside: f64,
    lag: u64,
    order: Order,
    /// The geysers' states and the server ticks they turn to them.
    states: &'a [(usize, &'static str)],
    /// The server throws the client by this speed every so many ticks.
    thrown: Option<(usize, [f64; 3])>,
    keys: fn(usize) -> (u8, f32),
}

const CALM: Scene = Scene {
    shafts: &[Shaft { x: CELL, water: 1 }],
    aside: 0.0,
    lag: 0,
    order: Order::Vanilla,
    states: &[(20, "continuous")],
    thrown: None,
    keys: |_| (0, 0.0),
};

struct Seen {
    lines: Vec<String>,
    sent: u32,
    /// The highest the client was over the floor, and the ticks it was pushed in.
    high: f64,
    pushed: u32,
}

fn sulfur(game: &Game<'_>, state: &str) -> BlockStateId {
    let registry = &game.pack.assets.registry;
    let id = registry.default_state("minecraft:potent_sulfur").unwrap();
    let mut block = registry.state(id).unwrap().clone();
    block
        .properties
        .insert("potent_sulfur_state".into(), state.into());
    registry.id(&block).unwrap()
}

/// The client's own geysers push it, each whose block it has blowing.
fn blow(bench: &mut Bench, shafts: &[Shaft], blowing: &[BlockStateId]) -> u32 {
    let mut pushed = 0;
    for shaft in shafts {
        if blowing.contains(&bench.block(shaft.sulfur()))
            && bench.client.bounds().intersects(shaft.column())
            && bench.client.velocity.y < shaft.limit() - 1.0e-7
        {
            bench.client.velocity.y += f64::from(0.2_f32);
            pushed += 1;
        }
    }
    pushed
}

fn play(scene: Scene, ticks: usize) -> Option<Seen> {
    std::env::var_os("HORIZON_TEST_RESOURCES")?;
    let mut out = None;
    let mut floor = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
        for x in 1..EDGE {
            for z in 1..EDGE {
                for y in FLOOR - 7..FLOOR {
                    put(x, y, z, "minecraft:stone");
                }
            }
        }
        for shaft in scene.shafts {
            let [x, y, z] = shaft.sulfur();
            put(x, y - 1, z, "minecraft:lava");
            put(x, y, z, "minecraft:potent_sulfur");
            for y in y + 1..FLOOR {
                put(x, y, z, "minecraft:water");
            }
        }
    };
    let middle = f64::from(CELL) + 0.5;
    let start = Vec3::new(middle + scene.aside, f64::from(FLOOR), middle);
    mod_platform::testing::with_mods(Vec::new().into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let mut bench = Bench::new(game, &mut floor, start);
            bench.lag = scene.lag;
            game.world.block_log = Some(Vec::new());
            let blowing = [sulfur(game, "erupting"), sulfur(game, "continuous")];
            let (mut high, mut pushed) = (0.0_f64, 0);
            for i in 0..ticks {
                if let Some((_, state)) = scene.states.iter().find(|s| s.0 == i) {
                    let state = sulfur(game, state);
                    for [x, y, z] in scene.shafts.iter().map(|s| s.sulfur()) {
                        game.world.set(x, y, z, state).unwrap();
                    }
                }
                if i == 20 {
                    bench.teleports = 0;
                }
                if let Some((every, velocity)) = scene.thrown
                    && i >= 40
                    && i % every == 0
                {
                    let hub = &mut game.lan.as_mut().unwrap().hub;
                    let g = hub.guest(CONN).unwrap();
                    g.send(&C::SetEntityMotion(play::SetEntityMotion {
                        id: g.entity_id,
                        velocity,
                    }));
                }
                let (keys, yaw) = (scene.keys)(i);
                bench.handle(game);
                if scene.order == Order::Horizon {
                    pushed += blow(&mut bench, scene.shafts, &blowing);
                }
                bench.client_tick(game, keys, yaw, 0.0, None, None);
                if scene.order == Order::Vanilla {
                    pushed += blow(&mut bench, scene.shafts, &blowing);
                }
                bench.server_tick(game);
                // `Level.tickBlockEntities`, after the players' packets.
                for shaft in scene.shafts {
                    let [x, y, z] = shaft.sulfur();
                    game.launch_potent_sulfur((x, y, z));
                }
                high = high.max(bench.client.position.y - f64::from(FLOOR));
            }
            let sent = bench.teleports;
            let lines = bench.finish(game).into_iter();
            out = Some(Seen {
                lines: lines.filter(|l| l.contains(" failed ")).collect(),
                sent,
                high,
                pushed,
            });
        });
    });
    Some(out.expect("the game ran"))
}

/// Plays `scene`: the prediction goes with the client all the way.
fn follows(what: &str, scene: Scene, ticks: usize) {
    let Some(seen) = play(scene, ticks) else {
        return;
    };
    let what = format!(
        "{what}, {:?} lag {} {:?}",
        scene.shafts, scene.lag, scene.order
    );
    assert!(seen.pushed > 20, "{what}: pushed {}", seen.pushed);
    assert!(seen.high > 2.0, "{what}: {} high", seen.high);
    assert!(
        seen.lines.is_empty() && seen.sent == 0,
        "{what}: sent back {}\n{}",
        seen.sent,
        seen.lines[..seen.lines.len().min(12)].join("\n")
    );
}

const ORDERS: [Order; 2] = [Order::Vanilla, Order::Horizon];

/// Turns round and walks a little to and fro in the column, now and then sneaking or jumping.
fn about(i: usize) -> (u8, f32) {
    let keys = match i % 60 {
        0..4 => FORWARD,
        20..24 => BACKWARD,
        30..34 => LEFT,
        40..44 => RIGHT,
        50..53 => JUMP,
        55..58 => SHIFT,
        _ => 0,
    };
    (keys, (i / 60 * 90 % 360) as f32)
}

#[test]
#[ignore = "daily"]
fn a_geyser_throws_a_player_up_as_predicted() {
    for order in ORDERS {
        for lag in [0, 4] {
            for shafts in [
                [Shaft { x: CELL, water: 1 }],
                [Shaft { x: CELL, water: 2 }],
                [Shaft { x: CELL, water: 4 }],
            ] {
                let still = Scene {
                    shafts: &shafts,
                    lag,
                    order,
                    ..CALM
                };
                follows("still", still, 260);
                follows(
                    "about",
                    Scene {
                        keys: about,
                        ..still
                    },
                    320,
                );
            }
        }
    }
}

/// A geyser that erupts for a while and rests, the client hearing of each late.
#[test]
#[ignore = "daily"]
fn an_erupting_geyser_is_predicted_as_it_starts_and_stops() {
    let states: Vec<_> = (0..8)
        .map(|k| (20 + 33 * k, ["erupting", "dormant"][k % 2]))
        .collect();
    for order in ORDERS {
        for lag in [0, 1, 5] {
            let scene = Scene {
                shafts: &[Shaft { x: CELL, water: 2 }],
                states: &states,
                lag,
                order,
                ..CALM
            };
            follows("erupting", scene, 300);
        }
    }
}

/// Two geysers of different depths side by side push a player between them twice a tick, and a
/// velocity from the server comes on top of one's push.
#[test]
#[ignore = "daily"]
fn geysers_side_by_side_and_a_velocity_over_one_are_predicted() {
    let two = [
        Shaft { x: CELL, water: 1 },
        Shaft {
            x: CELL + 1,
            water: 3,
        },
    ];
    for order in ORDERS {
        for lag in [0, 3] {
            let scene = Scene { lag, order, ..CALM };
            let between = Scene {
                shafts: &two,
                aside: 0.5,
                ..scene
            };
            follows("between", between, 260);
            let thrown = Scene {
                thrown: Some((27, [0.0, 0.25, 0.0])),
                ..scene
            };
            follows("thrown", thrown, 300);
        }
    }
}
