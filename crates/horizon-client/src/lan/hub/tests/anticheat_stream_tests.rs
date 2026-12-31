//! Seeded fuzz of the anticheat where a client's packets arrive: `Hub::drain_packets`, in a scene of
//! the real blocks with their collision shapes and the real state table. A client moved by the
//! game's own movement code over, into and beside every kind of block a player stands on (slabs,
//! stairs, fences, carpets, snow, scaffolding, ladders, vines, powder snow, pools with bubble
//! columns and waterlogged blocks, ledges it sneaks along) is never flagged by `ground`, never sent
//! back and never kicked; one that claims the ground in a fall has the claim dropped wherever the
//! air is open; and no stream of packets, however broken, does more than get its sender kicked.
//!
//! The scenes need the prepared vanilla data (`HORIZON_TEST_RESOURCES`): without it the tests pass
//! empty, unless `ANTICHEAT_FUZZ_STEPS` asked for the long stream.

use super::pending_move_tests::InboxItem;
use super::*;
use crate::lan::fuzz_rng::{Rng, extended, seeds, steps};
use crate::lan::prediction::{Over, Replay};
use crate::motion::{MotionWorld, PlayerMotion};
use crate::sprint::Keys;
use crate::test_fixtures::Vanilla;
use crate::{chunk::Chunk, world::World};
use horizon_anticheat::{Check, Config};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::{Empty, configuration::Ping};
use horizon_world::registry::BlockStateId;

/// Where a player stands on the scene's floor, its walls at 0 and `EDGE`, its roof at `ROOF`.
const FLOOR: i32 = 5;
const EDGE: i32 = 47;
const ROOF: i32 = 40;

const FORWARD: u8 = 1;
const BACKWARD: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;
const JUMP: u8 = 16;
const SHIFT: u8 = 32;
const SPRINT: u8 = 64;

/// The checks a packet stream alone can fail, writing no log. `timer` needs the wall clock and
/// `prediction` the game's replay: both are fuzzed where they live. `ground` and `combat` restrict
/// from their first flag, so every packet they judge false is dropped: these tests are about which
/// packets are judged, and the thresholds before a restriction are the anticheat crate's to test.
fn quiet() -> Config {
    let mut config = Config {
        log: String::new(),
        ..Config::default()
    };
    config.timer.enabled = false;
    config.prediction.enabled = false;
    (config.ground.restrict, config.ground.min_samples) = (1.0, 1);
    (config.combat.restrict, config.combat.min_samples) = (1.0, 1);
    config
}

fn fixture() -> Option<&'static Vanilla> {
    let fixture = crate::test_fixtures::vanilla();
    assert!(
        fixture.is_some() || !extended(),
        "ANTICHEAT_FUZZ_STEPS is set but there is no prepared vanilla data (HORIZON_TEST_RESOURCES)"
    );
    fixture
}

/// What a scene is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Yard {
    /// Every odd shape a player stands on or beside, on a stone floor.
    Shapes,
    /// A pool one to three deep: bubble columns up and down, waterlogged blocks, lily pads.
    Pool,
    /// Pillars with ladders, vines and scaffolding, walkways one block wide, powder snow.
    Towers,
    /// Shafts and cliffs to fall down along.
    Cliffs,
    /// Nothing but the floor.
    Bare,
}

const YARDS: [Yard; 4] = [Yard::Shapes, Yard::Pool, Yard::Towers, Yard::Cliffs];

/// Blocks with a shape of their own (their default states).
const SHAPES: [&str; 58] = [
    "minecraft:smooth_stone_slab",
    "minecraft:stone_stairs",
    "minecraft:oak_fence",
    "minecraft:cobblestone_wall",
    "minecraft:white_carpet",
    "minecraft:snow",
    "minecraft:oak_trapdoor",
    "minecraft:chest",
    "minecraft:cauldron",
    "minecraft:hopper",
    "minecraft:anvil",
    "minecraft:lantern",
    "minecraft:iron_chain",
    "minecraft:end_rod",
    "minecraft:flower_pot",
    "minecraft:honey_block",
    "minecraft:slime_block",
    "minecraft:soul_sand",
    "minecraft:mud",
    "minecraft:farmland",
    "minecraft:dirt_path",
    "minecraft:scaffolding",
    "minecraft:powder_snow",
    "minecraft:cobweb",
    "minecraft:sweet_berry_bush",
    "minecraft:glass_pane",
    "minecraft:iron_bars",
    "minecraft:campfire",
    "minecraft:composter",
    "minecraft:daylight_detector",
    "minecraft:enchanting_table",
    "minecraft:grindstone",
    "minecraft:lectern",
    "minecraft:stonecutter",
    "minecraft:bell",
    "minecraft:candle",
    "minecraft:turtle_egg",
    "minecraft:skeleton_skull",
    "minecraft:amethyst_cluster",
    "minecraft:pointed_dripstone",
    "minecraft:bamboo",
    "minecraft:big_dripleaf",
    "minecraft:azalea",
    "minecraft:moss_carpet",
    "minecraft:cake",
    "minecraft:brewing_stand",
    "minecraft:conduit",
    "minecraft:dragon_egg",
    "minecraft:end_portal_frame",
    "minecraft:lightning_rod",
    "minecraft:decorated_pot",
    "minecraft:sculk_sensor",
    "minecraft:sculk_shrieker",
    "minecraft:oak_fence_gate",
    "minecraft:white_bed",
    "minecraft:oak_door",
    "minecraft:short_grass",
    "minecraft:stone",
];

/// Blocks that hold water, placed under it.
const WET: [&str; 22] = [
    "minecraft:smooth_stone_slab",
    "minecraft:stone_stairs",
    "minecraft:oak_fence",
    "minecraft:cobblestone_wall",
    "minecraft:oak_trapdoor",
    "minecraft:chest",
    "minecraft:lantern",
    "minecraft:iron_chain",
    "minecraft:scaffolding",
    "minecraft:ladder",
    "minecraft:glass_pane",
    "minecraft:iron_bars",
    "minecraft:campfire",
    "minecraft:candle",
    "minecraft:sea_pickle",
    "minecraft:amethyst_cluster",
    "minecraft:pointed_dripstone",
    "minecraft:big_dripleaf",
    "minecraft:conduit",
    "minecraft:lightning_rod",
    "minecraft:sculk_sensor",
    "minecraft:oak_leaves",
];

/// The first state of block `name` that holds water (`wet`) or doesn't.
fn state(f: &Vanilla, name: &str, wet: bool) -> Option<BlockStateId> {
    if !wet {
        return f.assets.registry.default_state(name);
    }
    f.facts
        .states
        .iter()
        .position(|s| &*s.name == name && s.waterlogged)
        .map(|i| BlockStateId(i as _))
}

/// A scene of `yard`: a floor, walls and a roof around it, so nothing moved here leaves it.
fn scene(f: &Vanilla, yard: Yard, rng: &mut Rng) -> World {
    let block = |name: &str| state(f, name, false).unwrap_or_else(|| panic!("no block {name}"));
    let mut world = World::new(block("minecraft:air"), 0);
    for cx in -1..=3 {
        for cz in -1..=3 {
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            world.chunks.insert((cx, cz), std::sync::Arc::new(chunk));
        }
    }
    let stone = block("minecraft:stone");
    for x in 0..=EDGE {
        for z in 0..=EDGE {
            for y in 1..FLOOR {
                world.set(x, y, z, stone).unwrap();
            }
            world.set(x, ROOF, z, stone).unwrap();
            if x == 0 || z == 0 || x == EDGE || z == EDGE {
                for y in FLOOR..ROOF {
                    world.set(x, y, z, stone).unwrap();
                }
            }
        }
    }
    let inside = |rng: &mut Rng| (2 + rng.below(44) as i32, 2 + rng.below(44) as i32);
    match yard {
        Yard::Shapes => {
            for _ in 0..700 {
                let (x, z) = inside(rng);
                let Some(shape) = state(f, rng.pick(&SHAPES), false) else {
                    continue;
                };
                // On the floor, or on a block or two of stone.
                let up = rng.below(3) as i32;
                for y in FLOOR..FLOOR + up {
                    world.set(x, y, z, stone).unwrap();
                }
                world.set(x, FLOOR + up, z, shape).unwrap();
            }
        }
        Yard::Pool => {
            let water = block("minecraft:water");
            let columns: Vec<BlockStateId> = f
                .facts
                .states
                .iter()
                .enumerate()
                .filter(|(_, s)| &*s.name == "minecraft:bubble_column")
                .map(|(i, _)| BlockStateId(i as _))
                .collect();
            assert_eq!(columns.len(), 2, "a bubble column drags up or down");
            for x in 4..44 {
                for z in 4..44 {
                    // One to three deep, in strips.
                    let deep = 1 + (x / 5) % 3;
                    let column = rng.chance(0.06).then(|| rng.pick(&columns));
                    for y in FLOOR - deep..FLOOR {
                        world.set(x, y, z, column.unwrap_or(water)).unwrap();
                    }
                    if column.is_some() {
                        continue;
                    }
                    if rng.chance(0.15)
                        && let Some(wet) = state(f, rng.pick(&WET), true)
                    {
                        // On the pool's floor, or just under its surface.
                        let y = if rng.chance(0.5) {
                            FLOOR - deep
                        } else {
                            FLOOR - 1
                        };
                        world.set(x, y, z, wet).unwrap();
                    } else if rng.chance(0.04) {
                        world.set(x, FLOOR, z, block("minecraft:lily_pad")).unwrap();
                    }
                }
            }
        }
        Yard::Towers => {
            for _ in 0..40 {
                let (x, z) = inside(rng);
                let height = 2 + rng.below(8) as i32;
                let beside = rng.pick(&[
                    "minecraft:ladder",
                    "minecraft:vine",
                    "minecraft:twisting_vines",
                    "minecraft:scaffolding",
                    "minecraft:air",
                ]);
                for y in FLOOR..FLOOR + height {
                    world.set(x, y, z, stone).unwrap();
                    if z > 2 {
                        world.set(x, y, z - 1, block(beside)).unwrap();
                    }
                }
            }
            // Scaffolding on its own, and walkways one block wide two to four up.
            for _ in 0..25 {
                let (x, z) = inside(rng);
                for y in FLOOR..FLOOR + 2 + rng.below(7) as i32 {
                    world.set(x, y, z, block("minecraft:scaffolding")).unwrap();
                }
            }
            for _ in 0..12 {
                let (x, z) = inside(rng);
                let y = FLOOR + 1 + rng.below(3) as i32;
                let of = rng.pick(&[
                    "minecraft:stone",
                    "minecraft:smooth_stone_slab",
                    "minecraft:oak_fence",
                    "minecraft:glass_pane",
                ]);
                for x in x..(x + 3 + rng.below(8) as i32).min(EDGE) {
                    world.set(x, y, z, block(of)).unwrap();
                }
            }
            for _ in 0..10 {
                let (x, z) = inside(rng);
                for x in x..(x + 3).min(EDGE) {
                    for z in z..(z + 3).min(EDGE) {
                        for y in FLOOR..FLOOR + 2 {
                            world.set(x, y, z, block("minecraft:powder_snow")).unwrap();
                        }
                    }
                }
            }
        }
        Yard::Bare => {}
        Yard::Cliffs => {
            // Blocks of stone up to under the roof with shafts one and two wide down through
            // them, and open air between the blocks.
            for px in (2..EDGE - 6).step_by(9) {
                for pz in (2..EDGE - 6).step_by(9) {
                    let shaft = (px + 1 + rng.below(3) as i32, pz + 1 + rng.below(3) as i32);
                    let wide = 1 + rng.below(2) as i32;
                    for x in px..px + 6 {
                        for z in pz..pz + 6 {
                            let open = (shaft.0..shaft.0 + wide).contains(&x)
                                && (shaft.1..shaft.1 + wide).contains(&z);
                            if !open {
                                for y in FLOOR..ROOF - 4 {
                                    world.set(x, y, z, stone).unwrap();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    world
}

/// The keys and the look of a player, tick after tick: a few ticks of one thing, then another.
struct Pilot {
    keys: u8,
    left: u32,
    yaw: f32,
    turn: f32,
}

impl Pilot {
    fn new(rng: &mut Rng) -> Self {
        Self {
            keys: 0,
            left: 0,
            yaw: rng.range(-180.0, 180.0) as f32,
            turn: 0.0,
        }
    }

    fn next(&mut self, rng: &mut Rng) -> (u8, f32) {
        if self.left == 0 {
            self.left = 1 + rng.below(30) as u32;
            self.keys = match rng.below(16) {
                0 => 0,
                1 => FORWARD,
                2 | 3 => FORWARD | SPRINT,
                4 | 5 => FORWARD | SPRINT | JUMP,
                6 => FORWARD | JUMP,
                7 => BACKWARD,
                8 => LEFT | JUMP,
                // Along an edge, and off a scaffolding's top.
                9 | 10 => SHIFT,
                11 | 12 => FORWARD | SHIFT,
                13 => RIGHT | SHIFT,
                14 => JUMP,
                _ => rng.below(128) as u8,
            };
            self.turn = match rng.below(5) {
                0 | 1 => 0.0,
                2 => rng.range(-4.0, 4.0) as f32,
                3 => rng.range(-25.0, 25.0) as f32,
                _ => {
                    self.yaw += rng.range(-180.0, 180.0) as f32;
                    0.0
                }
            };
        }
        self.left -= 1;
        self.yaw = (self.yaw + self.turn + 180.0).rem_euclid(360.0) - 180.0;
        (self.keys, self.yaw)
    }
}

fn keys(input: u8) -> Keys {
    let key = |bit: u8| input & bit != 0;
    Keys {
        forward: key(FORWARD),
        backward: key(BACKWARD),
        left: key(LEFT),
        right: key(RIGHT),
        jump: key(JUMP),
        shift: key(SHIFT),
        sprint: key(SPRINT),
        ..Keys::default()
    }
}

/// What a client says about the ground under it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Claim {
    /// What its own movement found.
    Honest,
    /// The ground, always (a no-fall).
    Always,
    /// The ground on every tick it isn't on it whose count divides by this (a no-fall that claims
    /// once in a while, to stay under the levels).
    Every(u64),
}

/// A hub with one guest, the scene it is in, and the client that moves the guest.
struct Bench<'a> {
    f: &'static Vanilla,
    world: &'a mut World,
    hub: Hub,
    out: std::sync::mpsc::Receiver<crate::lan::Out>,
    client: PlayerMotion,
    /// What the client last told the server: where it is, its look, the ground, its keys, its sprint.
    told: ([f64; 3], [f32; 2], bool, u8, bool),
    /// Ticks since it last sent its position.
    reminder: u32,
    /// The teleports the server sent it, and what the server's log warned of.
    teleports: u32,
    warns: Vec<String>,
    /// The entities the server has around the player.
    entities: Vec<crate::lan::entity::EntityState>,
}

impl<'a> Bench<'a> {
    fn new(f: &'static Vanilla, world: &'a mut World, start: Vec3) -> Self {
        let (mut hub, out) = hub_with_a_guest();
        // The hub's state table knows the real blocks, as the game's does.
        hub.encoder = ChunkEncoder::new(
            f.facts
                .states
                .iter()
                .map(|s| (s.name.clone(), s.fluid_level > 0 || s.waterlogged)),
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        hub.ticks = 10;
        let at = [start.x, start.y, start.z];
        hub.guests.update(0, |g| {
            g.load_timeout = 0;
            g.position = at;
            g.first_good = at;
            (g.yaw, g.pitch) = (0.0, 0.0);
            g.last_reported = (at, [0.0, 0.0]);
            g.ticks = 1;
        });
        hub.set_anticheat(quiet());
        let mut client = PlayerMotion::new(&f.motion, start).unwrap();
        client.client_side = true;
        Self {
            f,
            world,
            hub,
            out,
            client,
            told: (at, [0.0, 0.0], false, 0, false),
            reminder: 0,
            teleports: 0,
            warns: Vec::new(),
            entities: Vec::new(),
        }
    }

    /// The server's tick with `packets` from the client in it.
    fn serve(&mut self, packets: Vec<S>) {
        self.hub.guests.update(0, |g| {
            g.inbox
                .extend(packets.into_iter().map(InboxItem::uncredited))
        });
        self.hub.ticks += 1;
        let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
        let mut ctx = TickCtx {
            sea_level: 63,
            world: self.world,
            entities: &self.entities,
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
            collision: Some(&self.f.collision),
            border: &border,
            streaming: None,
        };
        for event in self.hub.drain_packets(&mut ctx) {
            match event {
                HostEvent::TickEnd(conn, known) => self.hub.client_tick_end(conn, known),
                HostEvent::Warn(line) => self.warns.push(line),
                // What the game tells the anticheat of the packets it handles.
                HostEvent::Packet(conn, packet) => match &*packet {
                    S::ContainerClick(click) => {
                        self.hub.anticheat_container_click(conn, click);
                    }
                    S::UseItemOn(_) => {
                        self.hub.anticheat_block_place(conn);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        // The game takes the tick's moves.
        if !self.hub.guests.is_empty() {
            self.hub.guests.update(0, |g| g.moves.clear());
        }
        while self.out.try_recv().is_ok() {}
    }

    fn kicked(&self) -> Option<&str> {
        match self.hub.guests.iter().next() {
            Some(g) if g.left_reason.is_empty() => None,
            Some(g) => Some(&g.left_reason),
            None => Some("gone"),
        }
    }

    fn level(&self, check: Check) -> f32 {
        let anticheat = self.hub.anticheat.as_deref().unwrap();
        self.hub.guests[0].anticheat.vl_at(
            &anticheat.config,
            check,
            anticheat.now_ms(self.hub.ticks),
        )
    }

    /// One client tick and the server's tick that hears it. Returns whether the client was on the
    /// ground.
    fn tick(&mut self, input: u8, yaw: f32, claim: Claim, count: u64) -> bool {
        let (packets, grounded) = self.step(input, yaw, claim, count);
        self.serve(packets);
        grounded
    }

    /// The game's part of the server's tick for the anticheat (`Game::guest_replay`): the replay
    /// plays the client's ticks again, and the tick ends with a ping. Returns what landed off.
    fn replay(&mut self) -> Option<Over> {
        let fixture = self.f;
        let world = &mut *self.world;
        let over = self.hub.guests.update(0, |g| {
            let mut run = g.replay_motion(|body: &mut PlayerMotion, keys, sprinting| {
                MotionWorld {
                    entities: &[],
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
            });
            let waiting = g.awaiting_teleport.is_some();
            let (Some(record), Some(server)) = (g.record.as_deref_mut(), g.motion.as_deref())
            else {
                return None;
            };
            if let Some(restart) = record.take_restart() {
                let mut excused = restart.kept_motion;
                let mut replay = g
                    .replay
                    .take()
                    .and_then(|mut replay| {
                        let finished = replay.finish(record, server, &restart, &mut run);
                        excused |= replay.excused();
                        finished.then_some(replay)
                    })
                    .unwrap_or_else(|| Box::new(Replay::new(server, &restart).dressed(record)));
                replay.restart(&restart);
                if excused {
                    replay.excuse();
                }
                g.replay = Some(replay);
            }
            let replay = g.replay.as_deref_mut()?;
            let Some(over) = replay.catch_up_with(record, server, 0.03, 0.25, &mut run) else {
                g.replay = Some(Box::new(Replay::rebased(server, g.position, record)));
                return None;
            };
            ((over.ticks > 0 || over.gross > 0) && !waiting).then_some(over)
        });
        self.hub.anticheat_ping();
        over
    }

    /// The answers to the pings among what the server sent since the client last read it
    /// (ClientCommonPacketListenerImpl.handlePing): one each, in order, and none it did not send.
    fn pongs(&mut self) -> Vec<S> {
        let mut pongs = Vec::new();
        while let Ok(out) = self.out.try_recv() {
            let crate::lan::Out::Packet(body) = out else {
                continue;
            };
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let id = reader.varint().unwrap();
            if let Ok(C::Ping(ping)) = C::decode(id, &body[reader.position()..]) {
                pongs.push(S::Pong(Ping { id: ping.id }));
            }
        }
        pongs
    }

    /// One client tick with these keys and this look, as a vanilla client sends it
    /// (LocalPlayer.tick, sendPosition): its packets, and whether it was on the ground.
    fn step(&mut self, input: u8, yaw: f32, claim: Claim, count: u64) -> (Vec<S>, bool) {
        // The pings the server sent since, answered first.
        let mut packets = self.pongs();
        // A teleport the server sent: the client goes there and says so.
        if let Some((id, at)) = self.hub.guests[0].awaiting_teleport {
            self.teleports += 1;
            (self.client.position, self.client.velocity) =
                (Vec3::new(at[0], at[1], at[2]), Vec3::ZERO);
            self.told.0 = at;
            packets.push(S::AcceptTeleportation(play::AcceptTeleportation {
                id,
                x: at[0],
                y: at[1],
                z: at[2],
                yaw,
                pitch: 0.0,
            }));
        }
        // The server's own body of the player, which the game moves after the client's moves: its
        // pose (a swimmer's box is 0.6 tall) and its fall are the client's of the tick before.
        let body = Box::new(self.client.clone());
        self.hub.guests.update(0, |g| g.motion = Some(body));
        self.client.yaw = yaw;
        let fixture = self.f;
        MotionWorld {
            entities: &[],
            player: &mut self.client,
            scene: self.world,
            assets: &fixture.assets,
            collision_binding: &fixture.collision,
            resources: &fixture.motion,
            health: &fixture.motion.health,
            tag_items: None,
            block_registries: None,
            loop_context: crate::test_resources::server_loop_context(),
            damage_hooks: &crate::health::DamageHooks::NONE,
        }
        .controlled_simulation_tick(keys(input))
        .unwrap();
        let p = self.client.position;
        let at = [p.x, p.y, p.z];
        let grounded = self.client.ground.on_ground;
        let ground = match claim {
            Claim::Honest => grounded,
            Claim::Always => true,
            Claim::Every(n) => grounded || count.is_multiple_of(n),
        };
        if input != self.told.3 {
            packets.push(S::PlayerInput(play::PlayerInput { flags: input }));
        }
        if self.client.sprinting != self.told.4 {
            let action = if self.client.sprinting { 1 } else { 2 };
            packets.push(S::PlayerCommand(play::PlayerCommand {
                id: self.hub.guests[0].entity_id,
                action,
                data: 0,
            }));
        }
        self.reminder += 1;
        let d = [0, 1, 2].map(|k| at[k] - self.told.0[k]);
        let moved = d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 4.0e-8 || self.reminder >= 20;
        let turned = [yaw, 0.0] != self.told.1;
        let flags = u8::from(ground);
        let [x, y, z] = at;
        match (moved, turned) {
            (true, true) => packets.push(S::MovePlayerPosRot(play::MovePlayerPosRot {
                x,
                y,
                z,
                yaw,
                pitch: 0.0,
                flags,
            })),
            (true, false) => packets.push(S::MovePlayerPos(play::MovePlayerPos { x, y, z, flags })),
            (false, true) => packets.push(S::MovePlayerRot(play::MovePlayerRot {
                yaw,
                pitch: 0.0,
                flags,
            })),
            (false, false) if ground != self.told.2 => {
                packets.push(S::MovePlayerStatus(play::MovePlayerStatus { flags }));
            }
            (false, false) => {}
        }
        if moved {
            (self.told.0, self.reminder) = (at, 0);
        }
        self.told.1 = [yaw, 0.0];
        (self.told.2, self.told.3, self.told.4) = (ground, input, self.client.sprinting);
        packets.push(S::ClientTickEnd(Empty));
        (packets, grounded)
    }

    /// The blocks in and under the client's feet, for a failure's message.
    fn around(&self) -> String {
        let p = self.client.position;
        let name = |dy: i32| {
            let id = self.world.block(
                p.x.floor() as i32,
                p.y.floor() as i32 + dy,
                p.z.floor() as i32,
            );
            self.f
                .assets
                .registry
                .state(id)
                .map_or("?".to_owned(), |s| s.name.replace("minecraft:", ""))
        };
        format!(
            "at {:.3} {:.3} {:.3}, in {}, on {}, under it {}",
            p.x,
            p.y,
            p.z,
            name(0),
            name(-1),
            name(-2)
        )
    }
}

/// Somewhere in the scene with two blocks of air to stand in, above whatever is there, or (`high`)
/// up to twelve blocks above that, to fall from.
fn place(f: &Vanilla, world: &World, rng: &mut Rng, high: bool) -> Vec3 {
    let air = state(f, "minecraft:air", false).unwrap();
    let (x, z) = (2 + rng.below(44) as i32, 2 + rng.below(44) as i32);
    let free = |y: i32| world.block(x, y, z) == air;
    let mut y = (FLOOR - 3..ROOF - 2)
        .find(|&y| free(y) && free(y + 1))
        .unwrap_or(ROOF - 2);
    if high {
        let room = (y..ROOF - 2).take_while(|&y| free(y + 1)).count() as u64;
        y += rng.below(room.clamp(1, 12)) as i32;
    }
    Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
}

/// An honest client wherever it goes: `ground` and `packets` never flag it, the server never sends it back
/// (`moved wrongly`, `moved too quickly`), vanilla's floating kick never comes, and what it says of
/// the ground stands.
#[test]
fn an_honest_clients_packets_are_never_flagged_sent_back_or_kicked() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut flights, mut ticks, mut failures) = (0u32, 0usize, Vec::new());
    for seed in seeds(2) {
        for yard in YARDS {
            let mut rng = Rng::new(seed);
            let mut world = scene(f, yard, &mut rng);
            let mut left = steps(1500);
            while left > 0 {
                let length = left.min(60 + rng.below(240) as usize);
                left -= length;
                flights += 1;
                let high = rng.chance(0.4);
                let start = place(f, &world, &mut rng, high);
                let mut bench = Bench::new(f, &mut world, start);
                let mut pilot = Pilot::new(&mut rng);
                for i in 0..length {
                    ticks += 1;
                    let (input, yaw) = pilot.next(&mut rng);
                    let grounded = bench.tick(input, yaw, Claim::Honest, 0);
                    // As at the end of every server tick; the client answers in its next one.
                    bench.hub.anticheat_ping();
                    let level = bench.level(Check::Ground);
                    let packets = bench.level(Check::Packets);
                    let wrong = if let Some(reason) = bench.kicked() {
                        Some(format!("kicked: {reason}"))
                    } else if level > 0.0 {
                        Some(format!("ground level {level}"))
                    } else if packets > 0.0 {
                        Some(format!("packets level {packets}"))
                    } else if bench.teleports > 0 {
                        Some("sent back".to_owned())
                    } else if !bench.warns.is_empty() {
                        Some(bench.warns.join("; "))
                    } else if bench.hub.guests[0].on_ground != grounded {
                        Some(format!("the server has its ground as {}", !grounded))
                    } else {
                        None
                    };
                    if let Some(wrong) = wrong {
                        failures.push(format!(
                            "seed {seed}, {yard:?}, flight {flights} from {start:?}, tick {i}: {wrong}; keys {input}, {}; warned: {:?}",
                            bench.around(),
                            bench.warns
                        ));
                        break;
                    }
                }
            }
        }
    }
    println!("honest packets: {flights} flights, {ticks} ticks");
    assert!(
        failures.is_empty(),
        "{} of {flights} flights went wrong for an honest client\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// A no-fall: the ground claimed on every tick of a fall of thirty blocks. Along a wall as in the
/// open, no claim stands (the server never has the player on the ground) and each is flagged. A
/// claim beside a wall was not judged at all: down a shaft or a cliff's face each one stood, and
/// no fall was ever counted.
#[test]
fn a_claim_of_the_ground_in_a_fall_along_a_wall_is_dropped() {
    let Some(f) = fixture() else {
        return;
    };
    for against_the_wall in [true, false] {
        let mut world = scene(f, Yard::Bare, &mut Rng::new(0));
        let stone = state(f, "minecraft:stone", false).unwrap();
        for y in FLOOR..ROOF - 2 {
            world.set(20, y, 20, stone).unwrap();
        }
        // Flush against the wall's east face, walking into it, or three blocks off it.
        let x = if against_the_wall { 21.3 } else { 24.3 };
        let mut bench = Bench::new(f, &mut world, Vec3::new(x, 36.0, 20.5));
        let mut dropped = 0;
        for i in 0..40 {
            let before = bench.client.position.y;
            if bench.tick(FORWARD, 90.0, Claim::Always, i) {
                break;
            }
            // The fall starts on the tick after the first: the server has the player at rest
            // until it goes down.
            if bench.client.position.y >= before {
                continue;
            }
            let at = format!(
                "against the wall: {against_the_wall}, tick {i}, {}",
                bench.around()
            );
            assert_eq!(bench.kicked(), None, "{at}");
            assert!(!bench.hub.guests[0].on_ground, "the claim stood; {at}");
            assert_eq!(bench.teleports, 0, "{at}");
            dropped += 1;
        }
        let level = bench.level(Check::Ground);
        assert!(
            dropped >= 25 && level >= 20.0,
            "against the wall: {against_the_wall}: {dropped} claims dropped, level {level}"
        );
    }
}

/// No-falls down shafts and cliffs, steered by any keys, that claim the ground always or once in a
/// while: no claim stands anywhere between the floor and the blocks' tops, where nothing is under
/// the player.
#[test]
fn a_claim_of_the_ground_in_a_fall_never_stands() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut flights, mut claims, mut kicks, mut failures) = (0u32, 0u32, 0u32, Vec::new());
    for seed in seeds(2) {
        let mut rng = Rng::new(seed);
        let mut world = scene(f, Yard::Cliffs, &mut rng);
        let mut left = steps(1500);
        while left > 0 {
            let length = left.min(40 + rng.below(80) as usize);
            left -= length;
            flights += 1;
            let start = place(f, &world, &mut rng, true);
            let claim = if rng.chance(0.5) {
                Claim::Always
            } else {
                Claim::Every(2 + rng.below(14))
            };
            let mut bench = Bench::new(f, &mut world, start);
            let mut pilot = Pilot::new(&mut rng);
            for i in 0..length {
                if bench.kicked().is_some() {
                    kicks += 1;
                    break;
                }
                let (input, yaw) = pilot.next(&mut rng);
                let before = bench.client.position.y;
                let grounded = bench.tick(input, yaw, claim, i as u64);
                let y = bench.client.position.y;
                // In a fall between the floor and the blocks' tops: nothing there holds anyone.
                let falling = !grounded
                    && y < before
                    && y > f64::from(FLOOR) + 1.5
                    && before < f64::from(ROOF - 4) - 0.5;
                if !falling || !bench.told.2 {
                    continue;
                }
                claims += 1;
                if bench.kicked().is_none() && bench.hub.guests[0].on_ground {
                    failures.push(format!(
                        "seed {seed}, flight {flights} from {start:?}, tick {i}, {claim:?}: the claim stood; keys {input}, {}",
                        bench.around()
                    ));
                    break;
                }
            }
        }
    }
    println!("no-fall packets: {flights} flights, {claims} claims in a fall, {kicks} kicked");
    assert!(claims > 100, "{claims} claims");
    assert!(
        failures.is_empty(),
        "{} of {flights} no-falls had a claim stand\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The anticheat's settings with the replay on too, as the live server has it.
fn recording() -> Config {
    let mut config = quiet();
    config.prediction.enabled = true;
    config
}

/// A number a broken client may send where one near `near` belongs.
fn wild(rng: &mut Rng, near: f64) -> f64 {
    match rng.below(10) {
        0 => f64::NAN,
        1 => f64::INFINITY,
        2 => f64::NEG_INFINITY,
        3 => 1.0e308,
        4 => -3.1e7,
        5 => near + rng.range(-300.0, 300.0),
        6 => near + rng.range(-12.0, 12.0),
        _ => near + rng.range(-0.5, 0.5),
    }
}

fn wild_turn(rng: &mut Rng) -> f32 {
    match rng.below(7) {
        0 => f32::NAN,
        1 => f32::INFINITY,
        2 => 1.0e30,
        3 => -1.0e30,
        _ => rng.range(-400.0, 400.0) as f32,
    }
}

/// A packet no vanilla client would send here.
fn broken(rng: &mut Rng, bench: &Bench) -> S {
    let p = bench.client.position;
    let g = &bench.hub.guests[0];
    let flags = rng.below(4) as u8;
    match rng.below(13) {
        0 | 1 => S::MovePlayerPos(play::MovePlayerPos {
            x: wild(rng, p.x),
            y: wild(rng, p.y),
            z: wild(rng, p.z),
            flags,
        }),
        2 => S::MovePlayerPosRot(play::MovePlayerPosRot {
            x: wild(rng, p.x),
            y: wild(rng, p.y),
            z: wild(rng, p.z),
            yaw: wild_turn(rng),
            pitch: wild_turn(rng),
            flags,
        }),
        3 => S::MovePlayerRot(play::MovePlayerRot {
            yaw: wild_turn(rng),
            pitch: wild_turn(rng),
            flags,
        }),
        4 => S::MovePlayerStatus(play::MovePlayerStatus {
            flags: rng.below(256) as u8,
        }),
        // An accept of the teleport that waits, of one never sent, of one long accepted.
        5 | 6 => S::AcceptTeleportation(play::AcceptTeleportation {
            id: match rng.below(4) {
                0 => g.awaiting_teleport.map_or(0, |(id, _)| id),
                1 => g.teleport_counter,
                2 => g.teleport_counter.wrapping_add(1),
                _ => rng.next() as i32,
            },
            x: wild(rng, p.x),
            y: wild(rng, p.y),
            z: wild(rng, p.z),
            yaw: wild_turn(rng),
            pitch: wild_turn(rng),
        }),
        // An answer to a ping long past, to one not sent yet, to none.
        7 => S::Pong(Ping {
            id: match rng.below(3) {
                0 => rng.next() as i32,
                1 => bench.hub.ticks as i32 + rng.below(40) as i32,
                _ => bench.hub.ticks as i32 - rng.below(40) as i32,
            },
        }),
        8 => S::Attack(play::Attack {
            id: rng.below(5) as i32,
        }),
        9 => S::Punch(Empty),
        10 => S::PlayerInput(play::PlayerInput {
            flags: rng.below(256) as u8,
        }),
        11 => S::PlayerCommand(play::PlayerCommand {
            id: rng.below(3) as i32,
            action: rng.below(9) as i32,
            data: rng.below(300) as i32 - 100,
        }),
        _ => S::ClientTickEnd(Empty),
    }
}

/// Any stream of packets (positions and turns that are no numbers, or infinite, or far away; two
/// positions in a tick; ticks never ended, or ended many times; accepts of teleports never sent;
/// answers to pings never sent), among honest ticks, with the replay playing what the hub recorded:
/// the server goes on, the player is where a player can be, and its levels are levels.
#[test]
fn no_stream_of_packets_does_worse_than_get_its_sender_kicked() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut flights, mut kicks, mut packets_sent) = (0u32, 0u32, 0u64);
    for seed in seeds(2) {
        let mut rng = Rng::new(seed);
        let mut world = scene(f, Yard::Shapes, &mut rng);
        let mut left = steps(1500);
        while left > 0 {
            let length = left.min(30 + rng.below(200) as usize);
            left -= length;
            flights += 1;
            let start = place(f, &world, &mut rng, false);
            let mut bench = Bench::new(f, &mut world, start);
            bench.hub.set_anticheat(recording());
            bench.hub.guests.update(0, |g| {
                g.record
                    .get_or_insert_default()
                    .teleported([start.x, start.y, start.z], false);
            });
            let mut pilot = Pilot::new(&mut rng);
            // How broken this client is.
            let rate = rng.pick(&[0.02, 0.2, 0.7]);
            for i in 0..length {
                let at = format!("seed {seed}, flight {flights} from {start:?}, tick {i}");
                let began = std::time::Instant::now();
                if rng.chance(rate) {
                    let burst: Vec<S> = (0..1 + rng.below(6))
                        .map(|_| broken(&mut rng, &bench))
                        .collect();
                    packets_sent += burst.len() as u64;
                    bench.serve(burst);
                } else {
                    let (input, yaw) = pilot.next(&mut rng);
                    bench.tick(input, yaw, Claim::Honest, 0);
                }
                if bench.kicked().is_some() {
                    kicks += 1;
                    break;
                }
                bench.replay();
                assert!(
                    began.elapsed().as_secs() < 20,
                    "{at}: the tick took too long"
                );
                let g = &bench.hub.guests[0];
                assert!(
                    g.position.iter().all(|v| v.is_finite() && v.abs() <= 3.0e7)
                        && g.yaw.is_finite()
                        && g.pitch.is_finite(),
                    "{at}: the server has the player at {:?}, looking {} {}",
                    g.position,
                    g.yaw,
                    g.pitch
                );
                for check in [
                    Check::Ground,
                    Check::Blatant,
                    Check::Prediction,
                    Check::Combat,
                ] {
                    let level = bench.level(check);
                    // A level never passes 200.
                    assert!(
                        (0.0..=200.0).contains(&level),
                        "{at}: {check:?} level {level}"
                    );
                }
            }
        }
    }
    println!("broken packets: {flights} flights, {packets_sent} broken packets, {kicks} kicked");
    assert!(kicks > 0 && kicks < flights, "{kicks} of {flights} kicked");
}

/// Attacks as vanilla's clients send them, through the hub with the moves around them (an attack
/// holds the move queued behind it for the next tick): one or two clicks a tick on one entity, the
/// swing after the attack or before it (an older client behind a proxy), swings alone, whole
/// seconds of ticks heard at once after a lag. `combat` never flags one.
#[test]
fn attacks_as_a_vanilla_client_sends_them_are_never_flagged() {
    let Some(f) = fixture() else {
        return;
    };
    let (mut attacks, mut bursts) = (0u32, 0u32);
    for seed in seeds(2) {
        let mut rng = Rng::new(seed);
        let mut world = scene(f, Yard::Bare, &mut rng);
        let mut left = steps(1500);
        while left > 0 {
            let length = left.min(100 + rng.below(200) as usize);
            left -= length;
            let start = place(f, &world, &mut rng, false);
            let mut bench = Bench::new(f, &mut world, start);
            let mut pilot = Pilot::new(&mut rng);
            let swings_first = rng.chance(0.3);
            // Ticks the server hasn't heard yet.
            let (mut unheard, mut lag) = (Vec::new(), 0u64);
            for i in 0..length {
                let (input, yaw) = pilot.next(&mut rng);
                let (packets, _) = bench.step(input, yaw, Claim::Honest, 0);
                // Minecraft.handleKeybinds, before the player's own tick and its move.
                let target = rng.below(3) as i32;
                for _ in 0..[0, 0, 0, 1, 1, 2][rng.below(6) as usize] {
                    attacks += 1;
                    let attack = S::Attack(play::Attack { id: target });
                    if swings_first {
                        unheard.extend([S::Punch(Empty), attack]);
                    } else {
                        unheard.extend([attack, S::Punch(Empty)]);
                    }
                }
                if rng.chance(0.1) {
                    unheard.push(S::Punch(Empty));
                }
                unheard.extend(packets);
                if lag == 0 && rng.chance(0.03) {
                    (lag, bursts) = (1 + rng.below(30), bursts + 1);
                }
                if lag > 0 {
                    lag -= 1;
                    continue;
                }
                bench.serve(std::mem::take(&mut unheard));
                let level = bench.level(Check::Combat);
                assert!(
                    level == 0.0 && bench.kicked().is_none(),
                    "seed {seed}, tick {i}: combat level {level}, kicked {:?}, swings first: {swings_first}",
                    bench.kicked()
                );
            }
        }
    }
    println!("vanilla attacks: {attacks} attacks, {bursts} lag bursts");
}

/// What `combat` makes of the attacks no vanilla client sends: an attack without its swing is
/// flagged when its tick ends, or when the next attack comes in a tick that never ends
/// (ServerboundClientTickEndPacket withheld, which was never counted), and a second entity in one
/// tick at once, however the packets are ordered or batched. From its restriction on, the attacks
/// are dropped; the anticheat never kicks.
#[test]
fn attacks_no_vanilla_client_sends_are_flagged_and_then_dropped() {
    let Some(f) = fixture() else {
        return;
    };
    for aura in [
        "no swing",
        "no swing, ticks never ended",
        "two targets",
        "two targets, swings last",
    ] {
        let mut world = scene(f, Yard::Bare, &mut Rng::new(0));
        let mut bench = Bench::new(f, &mut world, Vec3::new(20.5, 5.0, 20.5));
        let (mut hits, mut flagged_by) = (0u32, None);
        for i in 0..60u64 {
            let (mut packets, _) = bench.step(0, i as f32, Claim::Honest, 0);
            let mut stream = match aura {
                "no swing" => vec![S::Attack(play::Attack { id: 7 })],
                // Turning on the spot: a position without a tick's end between is refused.
                "no swing, ticks never ended" => {
                    packets.clear();
                    vec![
                        S::Attack(play::Attack { id: 7 }),
                        S::MovePlayerRot(play::MovePlayerRot {
                            yaw: i as f32,
                            pitch: 0.0,
                            flags: 1,
                        }),
                    ]
                }
                "two targets" => vec![
                    S::Attack(play::Attack { id: 7 }),
                    S::Punch(Empty),
                    S::Attack(play::Attack { id: 8 }),
                    S::Punch(Empty),
                ],
                _ => vec![
                    S::Attack(play::Attack { id: 7 }),
                    S::Attack(play::Attack { id: 8 }),
                    S::Punch(Empty),
                    S::Punch(Empty),
                ],
            };
            stream.extend(packets);
            bench.hub.guests.update(0, |g| {
                g.inbox
                    .extend(stream.into_iter().map(InboxItem::uncredited))
            });
            // The attacks the hub hands to the game are the ones that land.
            bench.hub.ticks += 1;
            for _ in 0..3 {
                hits += drain_attacks(&mut bench);
            }
            if bench.level(Check::Combat) > 0.0 {
                flagged_by.get_or_insert(i);
            }
            if bench.kicked().is_some() {
                break;
            }
        }
        let level = bench.level(Check::Combat);
        println!(
            "{aura}: flagged by tick {flagged_by:?}, {hits} attacks landed, level {level}, kicked {:?}",
            bench.kicked()
        );
        assert!(
            flagged_by.is_some_and(|tick| tick <= 1),
            "{aura}: {flagged_by:?}"
        );
        assert_eq!(bench.kicked(), None, "{aura}: level {level}");
        assert!(hits <= 6, "{aura}: {hits} attacks landed");
    }
}

mod on_lifts;
mod over_water;
mod quiet_play;
mod recorder_fidelity;

/// One drain of the hub's packets: how many attacks it handed to the game.
fn drain_attacks(bench: &mut Bench) -> u32 {
    let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
    let mut ctx = TickCtx {
        sea_level: 63,
        world: bench.world,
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
        collision: Some(&bench.f.collision),
        border: &border,
        streaming: None,
    };
    let mut attacks = 0;
    for event in bench.hub.drain_packets(&mut ctx) {
        match event {
            HostEvent::TickEnd(conn, known) => bench.hub.client_tick_end(conn, known),
            HostEvent::Packet(_, packet) if matches!(*packet, S::Attack(_)) => attacks += 1,
            _ => {}
        }
    }
    attacks
}

/// A client that never ends its ticks (ServerboundClientTickEndPacket withheld: the timer's balance,
/// the replay's record and the swing count all go by it) cannot move: its second position is
/// refused as vanilla refuses two in one tick, with a kick.
#[test]
fn a_client_that_never_ends_its_ticks_cannot_move() {
    let Some(f) = fixture() else {
        return;
    };
    let mut world = scene(f, Yard::Bare, &mut Rng::new(0));
    let start = Vec3::new(20.5, 5.0, 20.5);
    let mut bench = Bench::new(f, &mut world, start);
    bench.hub.set_anticheat(recording());
    let mut ticks = 0;
    while bench.kicked().is_none() && ticks < 10 {
        let (mut packets, _) = bench.step(FORWARD | SPRINT, 0.0, Claim::Honest, 0);
        packets.retain(|packet| !matches!(packet, S::ClientTickEnd(_)));
        bench.serve(packets);
        ticks += 1;
    }
    assert_eq!(ticks, 2, "kicked: {:?}", bench.kicked());
    let moved = bench.hub.guests[0].position[2] - start.z;
    assert!((0.0..0.3).contains(&moved), "moved {moved}");
}

/// The packets that change a player's effects and attributes go into its record with what each
/// left the client with. The server's copy of the player has moved on by the time the replay
/// reaches them (here by the tick's ping: the effect gone again, the modifier off).
#[test]
fn effects_and_attributes_are_recorded_as_their_packets_left_them() {
    use crate::lan::prediction::record::{Change, Worn};
    let Some(f) = fixture() else {
        return;
    };
    let mut world = scene(f, Yard::Bare, &mut Rng::new(0));
    let start = Vec3::new(20.5, 5.0, 20.5);
    let mut bench = Bench::new(f, &mut world, start);
    bench.hub.set_anticheat(recording());
    let (speed, modifier) = ("minecraft:movement_speed", "minecraft:effect.speed");
    bench.hub.guests.update(0, |g| {
        g.record.get_or_insert_default();
        let id = g.entity_id;
        g.effects
            .add(crate::effects::EffectInstance::new("slow_falling", 100, 0));
        g.send(&C::UpdateMobEffect(play::UpdateMobEffect {
            id,
            effect: 0,
            amplifier: 0,
            duration: 100,
            flags: 0,
        }));
        g.effects.list.clear();
        g.send(&C::RemoveMobEffect(play::RemoveMobEffect { id, effect: 0 }));
        let mut body = Box::new(PlayerMotion::new(&f.motion, start).unwrap());
        body.set_modifier(speed, modifier, 0.4, "add_multiplied_total", true)
            .unwrap();
        g.motion = Some(body);
        g.send(&C::UpdateAttributes(play::UpdateAttributes {
            id,
            values: Vec::new(),
        }));
        let body = g.motion.as_mut().unwrap();
        body.set_modifier(speed, modifier, 0.4, "add_multiplied_total", false)
            .unwrap();
    });
    bench.hub.anticheat_ping();
    let record = bench.hub.guests[0].record.as_deref().unwrap();
    let last = record.changes();
    let slow = |change| match record.worn(change, Change::Effects) {
        Some(Worn::Effects(status)) => Some(status.slow_falling),
        _ => None,
    };
    assert_eq!([slow(last - 3), slow(last - 2)], [Some(true), Some(false)]);
    let attributes = Change::Attributes { sprint: None };
    let Some(Worn::Attributes(sent)) = record.worn(last - 1, attributes) else {
        panic!("the attributes' packet carried nothing");
    };
    let (mut sent, key) = ((**sent).clone(), sent.key(speed));
    assert!(sent.has_modifier(key, modifier).unwrap());
    // A dead player's client makes its player anew when it respawns: what the packets so far
    // left it with is gone, and the record starts over with the body the server gives it.
    assert!(record.started());
    bench.hub.guests.update(0, |g| g.dead = true);
    bench.hub.anticheat_ping();
    let record = bench.hub.guests[0].record.as_deref().unwrap();
    assert!(record.worn(last - 1, attributes).is_none() && !record.started());
    bench.hub.guests.update(0, |g| g.dead = false);
    bench.hub.anticheat_ping();
    assert!(bench.hub.guests[0].record.as_deref().unwrap().started());
}

/// Walk into and past the pointed dripstone shown to an older client at an icicle.
#[test]
fn honest_26_3_walk_beside_icicles() {
    use horizon_protocol::adapter::ServerVersion;
    let Some(f) = fixture() else { return };
    let mut server = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut client = scene(f, Yard::Bare, &mut Rng::new(1));
    for x in 6..=13 {
        server
            .set(x, FLOOR, 12, state(f, "minecraft:icicle", false).unwrap())
            .unwrap();
        client
            .set(
                x,
                FLOOR,
                12,
                state(f, "minecraft:pointed_dripstone", false).unwrap(),
            )
            .unwrap();
    }
    for x in [6.5, 13.5, 13.9, 14.0, 14.1, 5.9, 6.0, 6.1] {
        let start = Vec3::new(x, f64::from(FLOOR), 9.5);
        let mut bench = Bench::new(f, &mut server, start);
        bench.hub.set_anticheat(recording());
        bench
            .hub
            .guests
            .update(0, |g| g.sender.older_client = Some(ServerVersion::V26_3));
        for tick in 0..45 {
            std::mem::swap(bench.world, &mut client);
            let (packets, _) = bench.step(FORWARD, 0.0, Claim::Honest, tick);
            std::mem::swap(bench.world, &mut client);
            bench.serve(packets);
            if let Some(over) = bench.replay() {
                let guest = &bench.hub.guests[0];
                let replay = guest.replay.as_ref().unwrap();
                bench.hub.anticheat_prediction(
                    guest.conn,
                    &over,
                    replay.agreed(),
                    replay.blatant_boundary(),
                    "minecraft:overworld",
                    "none",
                );
            }
            assert!(bench.kicked().is_none());
            assert!(
                bench.hub.guests[0].awaiting_teleport.is_none(),
                "x={x} tick={tick}"
            );
            assert_eq!(bench.teleports, 0);
        }
        assert!(bench.client.position.z > 11.0);
    }
    // A listener can displace an accepted walk into the row. The remainder
    // must meet the same face as a real dripstone block at that column.
    {
        use super::pending_move_tests::{at, drain, standing};
        let mut hub = standing(true, vec![at(0.5)]);
        let _ = drain(&mut hub);
        let conn = hub.guests[0].conn;
        let border = crate::worldborder::WorldBorder::default();
        for step in 0..=20 {
            let z = 12.0 + f64::from(step) / 20.0;
            let mut remainder = |world: &World, version| {
                hub.guests.update(0, |g| {
                    g.sender.older_client = version;
                    g.position = [5.5, f64::from(FLOOR), z];
                    g.pending_move.as_mut().unwrap().report.to = [6.1, f64::from(FLOOR), z];
                });
                hub.recheck_displaced_report(conn, world, &f.collision, border.geometry());
                hub.guests[0].pending_move.as_ref().unwrap().report.to
            };
            let expected = remainder(&client, None);
            assert_eq!(
                remainder(&server, Some(ServerVersion::V26_3)),
                expected,
                "z={z}"
            );
        }
    }
}

#[test]
fn icicle_collision_still_rejects_occupied_positions() {
    use horizon_protocol::adapter::ServerVersion;
    let Some(f) = fixture() else { return };
    for block in ["minecraft:icicle", "minecraft:stone"] {
        let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
        for y in FLOOR..=FLOOR + 2 {
            world
                .set(6, y, 12, state(f, block, false).unwrap())
                .unwrap();
        }
        for version in [None, Some(ServerVersion::V26_3)] {
            let start = Vec3::new(6.5, f64::from(FLOOR), 11.5);
            let mut bench = Bench::new(f, &mut world, start);
            bench
                .hub
                .guests
                .update(0, |g| g.sender.older_client = version);
            bench.serve(vec![S::MovePlayerPos(play::MovePlayerPos {
                x: start.x,
                y: start.y,
                z: 12.5,
                flags: 1,
            })]);
            let guest = &bench.hub.guests[0];
            assert_eq!(guest.position[2], start.z, "{block} {version:?}");
            assert!(guest.awaiting_teleport.is_some(), "{block} {version:?}");
        }
    }
}

#[test]
fn a_26_3_walk_on_a_waterlogged_icicle_keeps_its_ground() {
    use horizon_protocol::adapter::ServerVersion;
    let Some(f) = fixture() else { return };
    let mut server = scene(f, Yard::Bare, &mut Rng::new(1));
    let mut client = scene(f, Yard::Bare, &mut Rng::new(1));
    server
        .set(10, FLOOR, 12, state(f, "minecraft:icicle", true).unwrap())
        .unwrap();
    client
        .set(
            10,
            FLOOR,
            12,
            state(f, "minecraft:pointed_dripstone", true).unwrap(),
        )
        .unwrap();
    let start = Vec3::new(9.95, f64::from(FLOOR + 1), 12.1);
    let mut bench = Bench::new(f, &mut server, start);
    bench
        .hub
        .guests
        .update(0, |g| g.sender.older_client = Some(ServerVersion::V26_3));
    let mut claims = 0;
    for tick in 0..5 {
        std::mem::swap(bench.world, &mut client);
        let (packets, grounded) = bench.step(FORWARD, 0.0, Claim::Honest, tick);
        std::mem::swap(bench.world, &mut client);
        bench.serve(packets);
        if grounded {
            claims += 1;
            assert!(bench.hub.guests[0].on_ground);
            assert_eq!(bench.level(Check::Ground), 0.0);
        }
    }
    assert!(claims >= 2, "{claims}");
}

#[test]
fn a_26_3_setback_after_placing_icicles_uses_the_dripstone_edge() {
    use horizon_protocol::adapter::ServerVersion;
    let Some(f) = fixture() else { return };
    let mut world = scene(f, Yard::Bare, &mut Rng::new(1));
    let (mut hub, _) = hub_with_a_guest();
    hub.guests
        .update(0, |g| g.sender.older_client = Some(ServerVersion::V26_3));
    let guest = &hub.guests[0];
    let border = crate::worldborder::WorldBorder::default();
    let safe = |w: &World, at| guest.safe_setback(w, &f.collision, border.geometry(), at);
    let left = [9.95, f64::from(FLOOR), 12.5];
    let right = [10.95, f64::from(FLOOR), 12.5];
    assert_eq!(safe(&world, left), left);
    for z in 12..=15 {
        world
            .set(10, FLOOR, z, state(f, "minecraft:icicle", false).unwrap())
            .unwrap();
    }
    for version in [ServerVersion::V26_3, ServerVersion::V1_21_4] {
        hub.guests
            .update(0, |g| g.sender.older_client = Some(version));
        let guest = &hub.guests[0];
        let safe = |at| guest.safe_setback(&world, &f.collision, border.geometry(), at);
        assert_ne!(safe(left), left);
        assert_eq!(safe(right), right);
    }
}
