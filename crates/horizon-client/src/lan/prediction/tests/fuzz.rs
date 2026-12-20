//! Seeded property fuzz of the replay (`Replay`, `is_gross_ground_speed`, `is_gross_air_fly`)
//! against the client's own movement code in a real scene: a client flown by random keys through
//! ice under a low ceiling, stairs and slabs, soul sand, honey and slime, water and bubble columns,
//! ladders, vines and scaffolding, a glide, pushes and blasts, teleports, late answers, bursts and
//! gaps is never flagged; one that lies about where it went (ground speed, flight across, flight up)
//! is sent back, then kicked.
//!
//! What the replay doesn't play is excused by the hub, not here: a ride (boat, minecart, mount) ends
//! the replay until the dismount's teleport, a firework or another entity near excuses the ticks, and
//! so does a riptide launch. Those are flown as the hub handles them: [`Event::Launch`] and
//! [`Event::Ride`].
//!
//! The scenes need the prepared vanilla data (`HORIZON_TEST_RESOURCES`): without it the tests pass
//! empty, as the others here do, unless `ANTICHEAT_FUZZ_STEPS` asked for the long stream.

use super::*;
use crate::lan::fuzz_rng::{Rng, extended, seeds, steps};
use crate::{chunk::Chunk, motion::MotionWorld, test_fixtures::Vanilla, world::World};
use horizon_anticheat::{Check, Config, Player};
use std::collections::VecDeque;

/// Where a player stands on the scene's floor (the floor's blocks are one below).
pub(super) const FLOOR: i32 = 5;
/// The scene's walls are at 0 and `EDGE`, its roof at `ROOF`.
pub(super) const EDGE: i32 = 47;
pub(super) const ROOF: i32 = 32;

pub(super) const FORWARD: u8 = 1;
pub(super) const BACKWARD: u8 = 2;
pub(super) const LEFT: u8 = 4;
pub(super) const RIGHT: u8 = 8;
pub(super) const JUMP: u8 = 16;
pub(super) const SHIFT: u8 = 32;
pub(super) const SPRINT: u8 = 64;

/// Where the scene's corner is in the world, across (`ANTICHEAT_FUZZ_ORIGIN=x,z`, whole chunks):
/// the same scene and the same flights far out, or where the coordinates are negative.
pub(super) fn origin() -> (i32, i32) {
    static ORIGIN: std::sync::OnceLock<(i32, i32)> = std::sync::OnceLock::new();
    *ORIGIN.get_or_init(|| {
        let Ok(text) = std::env::var("ANTICHEAT_FUZZ_ORIGIN") else {
            return (0, 0);
        };
        let (x, z) = text.split_once(',').expect("ANTICHEAT_FUZZ_ORIGIN is x,z");
        let (x, z): (i32, i32) = (x.trim().parse().unwrap(), z.trim().parse().unwrap());
        assert!(x % 16 == 0 && z % 16 == 0, "the origin is a chunk's corner");
        (x, z)
    })
}

/// Each client tick's end, less the origin, one a line (`ANTICHEAT_FUZZ_DUMP=file`): the same
/// seeds flown at two origins tell where the movement depends on the coordinates.
fn dump(i: usize, p: Vec3, replay_offset: f64) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::io::BufWriter<std::fs::File>>>> =
        std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::var("ANTICHEAT_FUZZ_DUMP").ok()?;
        Some(std::sync::Mutex::new(std::io::BufWriter::new(
            std::fs::File::create(path).unwrap(),
        )))
    });
    if let Some(file) = file {
        let (ox, oz) = origin();
        writeln!(
            file.lock().unwrap(),
            "{i} {:?} {:?} {:?} {replay_offset:e}",
            p.x - f64::from(ox),
            p.y,
            p.z - f64::from(oz)
        )
        .unwrap();
    }
}

/// The live server's `[anticheat.blatant]` (season 2), and `prediction` with the thresholds
/// docs/anticheat.md gives it once trusted (it only logs on the live server).
pub(super) fn live() -> Config {
    let mut c = Config::default();
    c.blatant.mode = horizon_anticheat::CheckMode::FlagAndTemporaryRestriction;
    c.blatant.restrict = 12.0;
    c.blatant.alert = 35.0;
    c.blatant.min_samples = 1;
    c.blatant.decay = 1.0;
    c.blatant.speed = 0.25;
    c.prediction.mode = horizon_anticheat::CheckMode::FlagAndTemporaryRestriction;
    c.prediction.restrict = 5.0;
    c.prediction.alert = 60.0;
    c.prediction.min_samples = 1;
    c
}

/// The prepared vanilla data, or None where there is none (CI): a run that asked for the long
/// stream without it fails instead of passing empty.
pub(super) fn fixture() -> Option<&'static Vanilla> {
    let fixture = crate::test_fixtures::vanilla();
    assert!(
        fixture.is_some() || !extended(),
        "ANTICHEAT_FUZZ_STEPS is set but there is no prepared vanilla data (HORIZON_TEST_RESOURCES)"
    );
    fixture
}

/// What the scene is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Terrain {
    /// Stone, with blocks to run into and jump on.
    Flat,
    /// Blue ice, packed ice and ice in patches, under the open sky.
    Ice,
    /// The same ice under a ceiling two blocks up (a "headhitter"), three up in places.
    Headhitter,
    /// Slabs, stairs and full steps.
    Steps,
    /// Soul sand, honey, slime, mud, cobwebs, powder snow, berry bushes.
    Soft,
    /// A pool three deep with bubble columns, and its shore.
    Water,
    /// Pillars with ladders, vines and scaffolding.
    Climb,
    /// The flat scene from high up, wearing an elytra.
    Sky,
}

const TERRAINS: [Terrain; 8] = [
    Terrain::Flat,
    Terrain::Ice,
    Terrain::Headhitter,
    Terrain::Steps,
    Terrain::Soft,
    Terrain::Water,
    Terrain::Climb,
    Terrain::Sky,
];

/// A scene of `terrain`: a floor, walls and a roof around it, so nothing flown here leaves it.
pub(super) fn scene(f: &Vanilla, terrain: Terrain, rng: &mut Rng) -> World {
    let registry = f.assets.registry;
    let state = |name: &str| {
        registry
            .default_state(name)
            .unwrap_or_else(|| panic!("no block {name}"))
    };
    let mut world = World::new(state("minecraft:air"), 0);
    let (ox, oz) = origin();
    for cx in -1..=3 {
        for cz in -1..=3 {
            let (cx, cz) = (cx + (ox >> 4), cz + (oz >> 4));
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            world.chunks.insert((cx, cz), std::sync::Arc::new(chunk));
        }
    }
    let mut put = |x: i32, y: i32, z: i32, name: &str| {
        world.set(x + ox, y, z + oz, state(name)).unwrap();
    };
    for x in 0..=EDGE {
        for z in 0..=EDGE {
            for y in 1..FLOOR {
                put(x, y, z, "minecraft:stone");
            }
            put(x, ROOF, z, "minecraft:stone");
            if x == 0 || z == 0 || x == EDGE || z == EDGE {
                for y in FLOOR..ROOF {
                    put(x, y, z, "minecraft:stone");
                }
            }
        }
    }
    // The floor in patches of 6 by 6.
    let patches = |put: &mut dyn FnMut(i32, i32, i32, &str), rng: &mut Rng, of: &[&str]| {
        for px in (1..EDGE).step_by(6) {
            for pz in (1..EDGE).step_by(6) {
                let name = rng.pick(of);
                for x in px..(px + 6).min(EDGE) {
                    for z in pz..(pz + 6).min(EDGE) {
                        put(x, FLOOR - 1, z, name);
                    }
                }
            }
        }
    };
    let inside = |rng: &mut Rng| (2 + rng.below(44) as i32, 2 + rng.below(44) as i32);
    let ice = [
        "minecraft:blue_ice",
        "minecraft:blue_ice",
        "minecraft:packed_ice",
        "minecraft:ice",
        "minecraft:stone",
    ];
    match terrain {
        Terrain::Flat | Terrain::Sky => {
            for _ in 0..40 {
                let (x, z) = inside(rng);
                for y in FLOOR..FLOOR + 1 + rng.below(2) as i32 {
                    put(x, y, z, "minecraft:stone");
                }
            }
        }
        Terrain::Ice => patches(&mut put, rng, &ice),
        Terrain::Headhitter => {
            patches(&mut put, rng, &ice);
            // Two blocks of room (a jump stops 0.2 up), three in every fourth strip.
            for x in 1..EDGE {
                for z in 1..EDGE {
                    let up = if (z / 6) % 4 == 3 { 3 } else { 2 };
                    put(x, FLOOR + up, z, "minecraft:stone");
                }
            }
        }
        Terrain::Steps => {
            for px in (1..EDGE).step_by(3) {
                for pz in (1..EDGE).step_by(3) {
                    let top = rng.pick(&[
                        None,
                        None,
                        Some("minecraft:smooth_stone_slab"),
                        Some("minecraft:stone"),
                        Some("minecraft:stone_stairs"),
                    ]);
                    let full = rng.below(3) as i32;
                    for x in px..(px + 3).min(EDGE) {
                        for z in pz..(pz + 3).min(EDGE) {
                            for y in FLOOR..FLOOR + full {
                                put(x, y, z, "minecraft:stone");
                            }
                            if let Some(top) = top {
                                put(x, FLOOR + full, z, top);
                            }
                        }
                    }
                }
            }
        }
        Terrain::Soft => {
            let soft = [
                "minecraft:soul_sand",
                "minecraft:honey_block",
                "minecraft:slime_block",
                "minecraft:mud",
                "minecraft:stone",
                "minecraft:powder_snow",
            ];
            patches(&mut put, rng, &soft);
            for _ in 0..60 {
                let (x, z) = inside(rng);
                let name = rng.pick(&[
                    "minecraft:cobweb",
                    "minecraft:sweet_berry_bush",
                    "minecraft:slime_block",
                    "minecraft:honey_block",
                ]);
                put(x, FLOOR + rng.below(2) as i32, z, name);
            }
        }
        Terrain::Water => {
            for x in 8..40 {
                for z in 8..40 {
                    let column = rng.chance(0.04);
                    for y in 2..FLOOR {
                        let name = if column {
                            "minecraft:bubble_column"
                        } else {
                            "minecraft:water"
                        };
                        put(x, y, z, name);
                    }
                }
            }
        }
        Terrain::Climb => {
            for _ in 0..30 {
                let (x, z) = inside(rng);
                let height = 3 + rng.below(8) as i32;
                let beside = rng.pick(&[
                    "minecraft:ladder",
                    "minecraft:vine",
                    "minecraft:twisting_vines",
                    "minecraft:scaffolding",
                ]);
                for y in FLOOR..FLOOR + height {
                    put(x, y, z, "minecraft:stone");
                    if z > 2 {
                        put(x, y, z - 1, beside);
                    }
                }
            }
        }
    }
    world
}

/// A scene with one floor everywhere and, with `room`, a ceiling that many blocks above it.
pub(super) fn room(f: &Vanilla, floor: &str, room: Option<i32>) -> World {
    let mut world = scene(f, Terrain::Ice, &mut Rng::new(0));
    let state = |name: &str| f.assets.registry.default_state(name).unwrap();
    let (ox, oz) = origin();
    for x in 1..EDGE {
        for z in 1..EDGE {
            world.set(x + ox, FLOOR - 1, z + oz, state(floor)).unwrap();
            if let Some(room) = room {
                world
                    .set(x + ox, FLOOR + room, z + oz, state("minecraft:stone"))
                    .unwrap();
            }
        }
    }
    world
}

/// The fixture and the scene a body ticks in.
pub(super) struct Sim<'a> {
    pub(super) f: &'a Vanilla,
    pub(super) world: World,
}

impl Sim<'_> {
    pub(super) fn tick<R>(
        &mut self,
        player: &mut PlayerMotion,
        f: impl FnOnce(&mut MotionWorld) -> R,
    ) -> R {
        let fixture = self.f;
        let resources = &fixture.motion;
        f(&mut MotionWorld {
            entities: &[],
            player,
            scene: &mut self.world,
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

    /// Somewhere in the scene with two blocks of air to stand in, above whatever is there.
    pub(super) fn place(&self, rng: &mut Rng) -> Vec3 {
        let air = self
            .f
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        let (x, z) = (2 + rng.below(44) as i32, 2 + rng.below(44) as i32);
        let (ox, oz) = origin();
        let (x, z) = (x + ox, z + oz);
        let free = |y: i32| self.world.block(x, y, z) == air;
        let y = (FLOOR..ROOF - 2)
            .find(|&y| free(y) && free(y + 1))
            .unwrap_or(ROOF - 2);
        Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
    }
}

/// The keys and the look of a player, tick after tick: a few ticks of one thing, then another.
struct Pilot {
    keys: u8,
    /// The keys change every other tick between `keys` and `keys ^ tap`: a jump or forward tapped.
    tap: u8,
    left: u32,
    yaw: f32,
    pitch: f32,
    turn: f32,
    /// Looks up and down as a swimmer or a glider does.
    steep: bool,
}

impl Pilot {
    fn new(rng: &mut Rng, steep: bool) -> Self {
        Self {
            keys: 0,
            tap: 0,
            left: 0,
            yaw: rng.range(-180.0, 180.0) as f32,
            pitch: 0.0,
            turn: 0.0,
            steep,
        }
    }

    fn next(&mut self, rng: &mut Rng, tick: usize) -> (u8, f32, f32) {
        if self.left == 0 {
            self.left = 1 + rng.below(30) as u32;
            self.tap = 0;
            self.keys = match rng.below(20) {
                0 => 0,
                1 => FORWARD,
                2 | 3 => FORWARD | SPRINT,
                4..=6 => FORWARD | SPRINT | JUMP,
                7 => FORWARD | JUMP,
                8 => FORWARD | LEFT | SPRINT,
                9 => FORWARD | RIGHT,
                10 => BACKWARD,
                11 => LEFT | JUMP,
                12 => SHIFT,
                13 => FORWARD | SHIFT,
                14 => JUMP,
                // A jump tapped every other tick: the fastest a vanilla client hops under a low
                // ceiling, since a jump held waits ten ticks.
                15 => {
                    self.tap = JUMP;
                    FORWARD | SPRINT | JUMP
                }
                // Forward tapped: a sprint by double tap.
                16 => {
                    self.tap = FORWARD;
                    FORWARD
                }
                17 => BACKWARD | RIGHT | JUMP,
                // Any keys at all.
                _ => rng.below(128) as u8,
            };
            self.turn = match rng.below(6) {
                0 | 1 => 0.0,
                2 => rng.range(-4.0, 4.0) as f32,
                3 => rng.range(-25.0, 25.0) as f32,
                4 => {
                    self.yaw += rng.range(-180.0, 180.0) as f32;
                    0.0
                }
                _ => rng.range(-1.0, 1.0) as f32,
            };
            self.pitch = if self.steep {
                rng.range(-60.0, 60.0) as f32
            } else {
                rng.range(-10.0, 30.0) as f32
            };
        }
        self.left -= 1;
        self.yaw = (self.yaw + self.turn + 180.0).rem_euclid(360.0) - 180.0;
        let keys = if tick.is_multiple_of(2) {
            self.keys
        } else {
            self.keys ^ self.tap
        };
        (keys, self.yaw, self.pitch)
    }
}

/// What happens to an honest player on a tick, besides its keys.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// ClientboundSetEntityMotionPacket: a hit's knockback.
    Push([f64; 3]),
    /// ClientboundAddEntityMotionPacket's impulse: a wind charge, an explosion.
    Blast([f64; 3]),
    /// The server stops the sprint (a hit landed): the flag and the modifier.
    SprintStopped,
    /// `/rtp`, `/home`: a teleport somewhere else in the scene.
    Teleport,
    /// The server hears nothing for this many ticks, then all of them at once.
    Burst(usize),
    /// A riptide launch: the client's own push, which the hub excuses while the spin lasts.
    Launch([f64; 3]),
    /// A ride (boat, minecart, mount) for this many ticks: the hub plays none of it, and the
    /// dismount is a teleport.
    Ride(usize),
    /// A potion drunk or run out, a beacon's reach entered or left, other boots: what the player
    /// has on it from now on, sent as its effects and the attributes their modifiers are on.
    Kit(Kit),
}

/// A lie a client tells about where its tick ended.
#[derive(Clone, Copy, Debug)]
pub(super) enum Cheat {
    /// On the ground, this far a tick the way it walks.
    Speed(f64),
    /// In the air at one height, this far a tick the way it looks.
    Fly(f64),
    /// Up, this far a tick.
    Rise(f64),
    /// Every jump held again as soon as it lands (no ten-tick wait), sprinting without telling the
    /// server: what the live log's most flagged client did under a two-block ceiling.
    Hop,
    /// Every move across this many times as long as its keys make it (1.05: a twentieth faster),
    /// on the ground and in the air, sprinting; `.1`: jumping too.
    Boost(f64, bool),
    /// Sprints without a word of it (it walks as far as the server knows); `.0`: jumping too.
    Sprint(bool),
    /// This much less of a fall on every tick in the air.
    Light(f64),
    /// Flies level at `.0` a tick for `.1` ticks, plays fair for `.2`, again and again.
    Bursts(f64, usize, usize),
}

/// The lines of a failed flight's trail.
const TRAIL: usize = 60;
/// The ticks after a start from lost history, or after a tick off by an item's use in a burst, in
/// which a counted tick is put down to the same: as many as the replay's own excuse lasts.
const AFTER: usize = 40;

/// What a flight came to.
#[derive(Debug, Default)]
pub(super) struct Flown {
    pub(super) ticks: usize,
    /// Ticks the replay counted against the player, and the farthest of them.
    pub(super) over: u32,
    pub(super) worst: f64,
    pub(super) gross: u32,
    pub(super) setbacks: u32,
    /// The tick of the first setback and of the kick.
    pub(super) first_setback: Option<usize>,
    pub(super) kicked: Option<usize>,
    /// The first tick counted, as played, with the ticks before it.
    first: Option<String>,
    pub(super) blatant: f32,
    pub(super) prediction: f32,
    /// Ticks counted where an item's use started or ended among ticks the server heard together (a
    /// burst): the replay has the server's use as it is when it plays them, and can't tell which
    /// of them it slowed. Never gross.
    late_use: u32,
    /// Ticks counted in a glide, which the game excuses.
    glide: u32,
    /// Ticks counted soon after the replay started again from history the record no longer kept:
    /// what the client keeps that no move shows (the ground under it, its sneak) is unknown, and
    /// the new start's excuse ends with the first tick that agrees, which a client standing still
    /// does at once. Never gross.
    lost: u32,
    /// The highest prediction level the ticks of those two kinds would come to, counted as the
    /// server counts them (the check takes no action by default).
    noise: f32,
    /// The first tick the prediction counted, the first gross one, and the tick the prediction's
    /// level reached its kick (`prediction` only logs on the live server: nothing is done then).
    pub(super) first_over: Option<usize>,
    pub(super) first_gross: Option<usize>,
    pub(super) prediction_kick: Option<usize>,
    /// How far the client got across from its start, and the highest it was above it.
    pub(super) across: f64,
    pub(super) up: f64,
}

/// What a player has on it for a whole flight: a beacon's or a potion's effects, and its boots.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Kit {
    /// Speed's and Slowness's levels.
    speed: u8,
    slowness: u8,
    /// Jump Boost's and Levitation's amplifiers (1: level II).
    jump_boost: Option<i32>,
    levitation: Option<i32>,
    slow_falling: bool,
    dolphins_grace: bool,
    weaving: bool,
    /// Depth Strider's level.
    depth_strider: u8,
}

impl Kit {
    /// Some of it, any of it together: Speed II on blue ice, Jump Boost II under a low ceiling,
    /// Dolphin's Grace with Depth Strider III in a bubble column.
    fn some(rng: &mut Rng) -> Self {
        let mut level = |chance: f64, most: u64| {
            if rng.chance(chance) {
                1 + rng.below(most) as u8
            } else {
                0
            }
        };
        let (speed, slowness, depth_strider) = (level(0.4, 2), level(0.15, 2), level(0.3, 3));
        let (jump_boost, levitation) = (level(0.35, 2), level(0.08, 2));
        Self {
            speed,
            slowness,
            jump_boost: jump_boost.checked_sub(1).map(i32::from),
            levitation: levitation.checked_sub(1).map(i32::from),
            slow_falling: rng.chance(0.25),
            dolphins_grace: rng.chance(0.25),
            weaving: rng.chance(0.15),
            depth_strider,
        }
    }

    /// On a body: the effects' flags, and the attribute modifiers as the game gives them
    /// (`MobEffect.addAttributeModifier`: the amount times the level; the enchantment's by level).
    fn put_on(&self, player: &mut PlayerMotion) {
        self.effects_on(player);
        let speed = "minecraft:movement_speed";
        for (attribute, id, amount, operation, level) in [
            (
                speed,
                "minecraft:effect.speed",
                f64::from(0.2_f32),
                "add_multiplied_total",
                self.speed,
            ),
            (
                speed,
                "minecraft:effect.slowness",
                f64::from(-0.15_f32),
                "add_multiplied_total",
                self.slowness,
            ),
            (
                "minecraft:water_movement_efficiency",
                "minecraft:enchantment.depth_strider/feet",
                f64::from(0.333_333_34_f32),
                "add_value",
                self.depth_strider,
            ),
        ] {
            player
                .set_modifier(
                    attribute,
                    id,
                    amount * f64::from(level),
                    operation,
                    level > 0,
                )
                .unwrap();
        }
    }
}

impl Kit {
    /// The effects' flags alone (ClientboundUpdateMobEffectPacket, ClientboundRemoveMobEffectPacket).
    fn effects_on(&self, player: &mut PlayerMotion) {
        player.status.jump_boost = self.jump_boost;
        player.status.levitation = self.levitation;
        player.status.slow_falling = self.slow_falling;
        player.status.dolphins_grace = self.dolphins_grace;
        player.status.weaving = self.weaving;
    }
}

/// What `change` carries, as the hub takes it when the packet goes out (`Guest::note_change`).
fn carried(change: Change, body: &PlayerMotion) -> Option<Worn> {
    match change {
        Change::Attributes { .. } => Some(Worn::Attributes(Box::new(body.attributes.clone()))),
        Change::Effects => Some(Worn::Effects(body.status.clone())),
        _ => None,
    }
}

/// The server's side of one client: its record, replay and levels.
struct Server {
    record: Record,
    replay: Replay,
    body: PlayerMotion,
    levels: Player,
    config: Config,
}

/// One client's flight.
#[derive(Clone, Copy)]
pub(super) struct Flight {
    start: Vec3,
    ticks: usize,
    /// An elytra on.
    glider: bool,
    /// Looks up and down as a swimmer or a glider does.
    steep: bool,
    /// The chance of an [`Event`] on each tick.
    chance: f64,
    /// Honest, or lying this way from tick 20 on.
    cheat: Option<Cheat>,
    /// The keys the client says it holds (ServerboundPlayerInputPacket) instead of the ones it
    /// does: a client that never sends them says none.
    pub(super) told: Option<u8>,
    /// The blatant check's `kick` and `decay`, where they aren't [`live`]'s.
    pub(super) kick: Option<(f32, f32)>,
    /// What the player has on it, on the client and on the server alike.
    kit: Kit,
}

impl Flight {
    /// A flight on foot from `start`, without events.
    pub(super) fn of(start: Vec3, ticks: usize, cheat: Option<Cheat>) -> Self {
        Self {
            start,
            ticks,
            glider: false,
            steep: false,
            chance: 0.0,
            cheat,
            told: None,
            kick: None,
            kit: Kit::default(),
        }
    }
}

/// Flies a client in `sim` as the server hears it.
pub(super) fn fly(sim: &mut Sim<'_>, rng: &mut Rng, flight: &Flight) -> Flown {
    let Flight {
        start,
        ticks,
        glider,
        steep,
        chance,
        cheat,
        told,
        kick,
        kit,
    } = *flight;
    let fixture = sim.f;
    let resources = &fixture.motion;
    // No fall here ends the flight: a dead player doesn't move.
    let new = |at: Vec3, client_side: bool| {
        let mut player = PlayerMotion::new(resources, at).unwrap();
        (player.client_side, player.invulnerable, player.glider) = (client_side, true, glider);
        // A server's client ends no glide of its own: the server's flag does.
        player.server_owns_glide = client_side;
        kit.put_on(&mut player);
        player
    };
    let (mut client, body) = (new(start, true), new(start, false));
    if !glider {
        for _ in 0..15 {
            sim.tick(&mut client, |w| {
                w.controlled_simulation_tick(Keys::default())
            })
            .unwrap();
        }
    }
    // The start is a join where the client came to rest: nothing of the fall there is left in it
    // (a block's slowdown would be), and the replay starts with it.
    let at = client.position;
    client = new(at, true);
    let mut record = Record::default();
    record.teleported([at.x, at.y, at.z], false);
    let replay = Replay::new(&body, &record.take_restart().unwrap());
    let mut server = Server {
        record,
        replay,
        body,
        levels: Player::default(),
        config: live(),
    };
    if let Some((kick, decay)) = kick {
        (server.config.blatant.alert, server.config.blatant.decay) = (kick, decay);
    }
    // The attributes the server sends: its copy's, which no sprint or frost of the client's is in.
    let attributes = server.body.attributes.clone();
    // As the hub does at a tick's ping (`Hub::anticheat_ping`).
    for change in [Change::Attributes { sprint: None }, Change::Effects] {
        server.record.start(carried(change, &server.body).unwrap());
    }
    // Each change of what the player has on it: the server tick that sent it, the kit and the
    // server's attributes from then on. The client takes a change as it was sent.
    let (mut worn, mut kits) = (kit, Vec::new());
    // Whether the server has the player sprinting: as the client last said, or stopped since.
    let (mut heard_sprint, mut server_sprint) = (false, false);
    // A sprint change the server heard, until its next tick sends the movement speed back.
    let mut echo = None::<bool>;
    let mut pilot = Pilot::new(rng, steep);
    // The way a cheat walks along z, turned around before the scene's walls.
    let mut heading = 1.0_f64;
    if let Some(cheat) = cheat {
        // A cheat holds its keys, so its lie is the same every tick.
        pilot.yaw = 0.0;
        pilot.keys = match cheat {
            Cheat::Speed(_) | Cheat::Fly(_) | Cheat::Bursts(..) => FORWARD,
            Cheat::Rise(_) => 0,
            Cheat::Hop | Cheat::Light(_) | Cheat::Boost(_, true) | Cheat::Sprint(true) => {
                FORWARD | SPRINT | JUMP
            }
            Cheat::Boost(_, false) | Cheat::Sprint(false) => FORWARD | SPRINT,
        };
        pilot.left = u32::MAX;
    }
    let mut flown = Flown::default();
    // The levels of the ticks put down to an item's use in a burst or to lost history.
    let mut noise = Player::default();
    // The last server tick the client has handled, and how many ticks behind its answers are.
    let (mut seen, mut lag) = (None::<u64>, rng.below(4));
    // What the server sent that the client hasn't handled yet.
    let mut sent: VecDeque<(u64, Change)> = VecDeque::new();
    // A teleport on its way to the client: the server tick that sent it, and where to.
    let mut teleport: Option<(u64, Vec3)> = None;
    let (mut unheard, mut spin, mut ride) = (0usize, 0usize, 0usize);
    // Out of a vehicle on the server, the teleport that says so on its way to the client.
    let mut dismounting = false;
    // The server's flag for the player's glide, the server tick its end goes out on (the one after
    // the server ended it), and a glide the client started that the server hasn't heard of.
    let (mut server_glide, mut glide_end, mut glide_started) = (false, None::<u64>, false);
    // An item in use (food, a bow): the client's ticks of it, and the server's, which start when
    // it hears the first of them and last as long. `started` is a start the server hasn't heard.
    let (mut using, mut server_using) = (0..0usize, 0..0usize);
    let mut started: Option<usize> = None;
    // The client's use packets so far: the last one's sequence.
    let mut uses = 0;
    // The use key tapped: the short uses still to come, the tick the next one starts, and whether
    // the use under way is one the client lets go of itself (ServerboundPlayerActionPacket
    // RELEASE_USE_ITEM), which ends for the server when it hears that.
    let (mut taps, mut tap_at, mut let_go) = (0usize, 0usize, false);
    // A tap started among ticks the server hasn't heard yet.
    let mut tapped_unheard = false;
    // A use the server heard start late ends late for it too, and the ten ticks the replay is
    // unsure of a use after its end start at a burst's first tick, wherever in it the use ended:
    // until the use is over on both sides and ten ticks after, its ticks may be off.
    let mut late_until = 0usize;
    // Until this tick, a counted tick is put down to a start from lost history ([`AFTER`]).
    let mut lost_until = 0usize;
    // The last ticks as played and what happened around them, for a failure's message.
    let mut trail: VecDeque<String> = VecDeque::new();
    let note = |trail: &mut VecDeque<String>, line: String| {
        if trail.len() == TRAIL {
            trail.pop_front();
        }
        trail.push_back(line);
    };
    // Client ticks ended since the replay last caught up.
    let mut unplayed = 0usize;
    for i in 0..ticks {
        flown.ticks = i + 1;
        let tick = i as u64;
        // What the server does this tick.
        let event = (cheat.is_none() && rng.chance(chance)).then(|| match rng.below(14) {
            0..=2 => Event::Push([
                rng.range(-0.6, 0.6),
                rng.range(0.1, 0.5),
                rng.range(-0.6, 0.6),
            ]),
            3 | 4 => Event::Blast([
                rng.range(-1.4, 1.4),
                rng.range(0.0, 1.6),
                rng.range(-1.4, 1.4),
            ]),
            5 => Event::SprintStopped,
            6 | 7 => Event::Teleport,
            8 | 9 => {
                let most = if rng.chance(0.2) { 60 } else { 8 };
                Event::Burst(1 + rng.below(most) as usize)
            }
            10 => {
                let yaw = f64::from(pilot.yaw).to_radians();
                let speed = rng.range(1.0, 3.0);
                Event::Launch([-yaw.sin() * speed, rng.range(0.0, 1.2), yaw.cos() * speed])
            }
            11 => Event::Ride(5 + rng.below(40) as usize),
            _ => Event::Kit(if rng.chance(0.3) {
                Kit::default()
            } else {
                Kit::some(rng)
            }),
        });
        if let Some(event) = &event {
            note(&mut trail, format!("tick {i}: {event:?}"));
        }
        if glide_end == Some(tick) {
            glide_end = None;
            server.record.changed(tick, Change::Gliding(false));
            sent.push_back((tick, Change::Gliding(false)));
        }
        // The sprint the server heard changed its own copy of the player (ServerPlayer.setSprinting:
        // the shared flag and the movement speed's modifier), and both go back to the client with
        // the tick's others (ServerEntity.sendDirtyEntityData). They reach it ticks later: a
        // client that has ended the sprint since has it back until the next ones come.
        for change in echo.take().into_iter().flat_map(|sprint| {
            let sprint_modifier = Change::Attributes {
                sprint: Some(sprint),
            };
            [Change::Sprinting(sprint), sprint_modifier]
        }) {
            server.record.changed(tick, change);
            if let Some(worn) = carried(change, &server.body) {
                server.record.wore(worn);
            }
            sent.push_back((tick, change));
        }
        match event {
            Some(Event::Push(v)) => {
                let v = horizon_protocol::buf::LpVec3::quantize(v);
                server.record.changed(tick, Change::Velocity(v));
                sent.push_back((tick, Change::Velocity(v)));
            }
            Some(Event::Blast(k)) => {
                server.record.changed(tick, Change::Knockback(k));
                sent.push_back((tick, Change::Knockback(k)));
            }
            Some(Event::Kit(new)) => {
                let old = std::mem::replace(&mut worn, new);
                new.put_on(&mut server.body);
                kits.push((tick, new, server.body.attributes.clone()));
                // The attributes go out when a modifier changed: with the movement speed's, the
                // sprint modifier as the server has it.
                let speed = (old.speed, old.slowness) != (new.speed, new.slowness);
                let mut changes = vec![Change::Effects];
                if speed || old.depth_strider != new.depth_strider {
                    changes.push(Change::Attributes {
                        sprint: speed.then_some(server_sprint),
                    });
                }
                for change in changes {
                    server.record.changed(tick, change);
                    if let Some(worn) = carried(change, &server.body) {
                        server.record.wore(worn);
                    }
                    sent.push_back((tick, change));
                }
            }
            Some(Event::SprintStopped) => {
                server_sprint = false;
                for change in [
                    Change::Sprinting(false),
                    Change::Attributes {
                        sprint: Some(false),
                    },
                ] {
                    server.record.changed(tick, change);
                    if let Some(worn) = carried(change, &server.body) {
                        server.record.wore(worn);
                    }
                    sent.push_back((tick, change));
                }
            }
            Some(Event::Teleport) if teleport.is_none() && ride == 0 && !dismounting => {
                teleport = Some((tick, sim.place(rng)));
                server.record.changed(tick, Change::Teleport);
            }
            Some(Event::Burst(n)) => unheard = unheard.max(n),
            Some(Event::Launch(v)) if ride == 0 && !dismounting => {
                client.velocity = client.velocity.add_vector(Vec3::new(v[0], v[1], v[2]));
                spin = 20;
            }
            Some(Event::Ride(n)) if teleport.is_none() && ride == 0 && !dismounting => ride = n,
            _ => {}
        }
        server.record.pinged(tick);
        // The client's answers, some ticks behind: a slow connection, and a worse one for a while.
        if rng.chance(0.05) {
            let most = if rng.chance(0.2) { 30 } else { 6 };
            lag = rng.below(most);
        }
        if let Some(handled) = tick.checked_sub(lag)
            && seen.is_none_or(|s| handled > s)
        {
            seen = Some(handled);
            assert!(server.record.pong(handled, tick));
        }
        // The client handles what it has heard by now, before its tick, in the order sent: what
        // came before a teleport, the teleport, then what came after it.
        let handle = |client: &mut PlayerMotion,
                      sent: &mut VecDeque<(u64, Change)>,
                      up_to: Option<u64>| {
            while let Some(&(at, change)) = sent.front()
                && up_to.is_some_and(|s| at <= s)
            {
                sent.pop_front();
                match change {
                    Change::Velocity(v) => client.velocity = Vec3::new(v[0], v[1], v[2]),
                    Change::Knockback(k) => {
                        client.velocity = client.velocity.add_vector(Vec3::new(k[0], k[1], k[2]));
                    }
                    Change::Sprinting(sprinting) => client.sprinting = sprinting,
                    Change::Attributes { sprint } => {
                        // The packet carries the server's modifiers, and the client takes them
                        // for its own: a slowdown it gave itself (powder snow's frost) is gone
                        // until its tick gives it again.
                        let sprint = sprint.unwrap_or_else(|| client.has_sprint_modifier());
                        client.attributes = kits
                            .iter()
                            .rev()
                            .find(|kit| kit.0 <= at)
                            .map_or(&attributes, |kit| &kit.2)
                            .clone();
                        client.set_sprint_modifier(sprint).unwrap();
                    }
                    Change::Gliding(gliding) => client.fall_flying = gliding,
                    Change::Effects => {
                        if let Some(kit) = kits.iter().rev().find(|kit| kit.0 <= at) {
                            kit.1.effects_on(client);
                        }
                    }
                    Change::Abilities | Change::Teleport => {}
                }
            }
        };
        let before_teleport = teleport.map_or(u64::MAX, |(at, _)| at);
        handle(&mut client, &mut sent, seen.map(|s| s.min(before_teleport)));
        if let Some((at, to)) = teleport
            && seen.is_some_and(|s| at <= s)
        {
            // The client takes the teleport and accepts it; the server plays what came before it,
            // then goes on from there (Game::guest_replay).
            teleport = None;
            // Out of a vehicle, the client is as new: what it did in there was the vehicle's.
            let dismounted = std::mem::take(&mut dismounting);
            if dismounted {
                client = new(to, true);
                (server_glide, glide_end, glide_started) = (false, None, false);
                // What it had on it when the teleport was sent, it still has.
                if let Some(kit) = kits.iter().rev().find(|kit| kit.0 <= at) {
                    kit.1.effects_on(&mut client);
                    client.attributes = kit.2.clone();
                }
            }
            // A glide the client started before it accepted, the server heard before the accept
            // (the burst ends here): the replay that starts from the server's copy has it.
            if std::mem::take(&mut glide_started) && !server_glide {
                server_glide = true;
                server.record.changed(tick, Change::Gliding(true));
                sent.push_back((tick, Change::Gliding(true)));
            }
            server.body.fall_flying = server_glide;
            (client.position, client.velocity) = (to, Vec3::ZERO);
            server.body.ticks_frozen = client.ticks_frozen;
            server.record.teleported([to.x, to.y, to.z], false);
            let restart = server.record.take_restart().unwrap();
            let Server {
                record,
                replay,
                body,
                ..
            } = &mut server;
            // The server kept no replay of a player in a vehicle.
            let finished = !dismounted
                && replay.finish(record, body, &restart, |b, keys, sprinting| {
                    sim.tick(b, |w| w.replayed_tick(keys, sprinting))
                });
            let excused = !dismounted && replay.excused();
            if !finished {
                *replay = Replay::new(body, &restart).dressed(record);
            }
            replay.restart(&restart);
            if excused {
                replay.excuse();
            }
            (unheard, unplayed) = (0, 0);
            note(
                &mut trail,
                format!("tick {i}: teleport of tick {at} accepted, to {to:?}"),
            );
            handle(&mut client, &mut sent, seen);
        }
        if ride > 0 || dismounting {
            // In a vehicle: the client's moves are the vehicle's, and the server replays none of
            // them until the dismount's teleport starts a replay again.
            if ride > 0 {
                ride -= 1;
                if ride == 0 {
                    (teleport, dismounting) = (Some((tick, sim.place(rng))), true);
                    server.record.changed(tick, Change::Teleport);
                }
            }
            continue;
        }
        // The client's tick.
        if cheat.is_some() {
            if client.position.z > 40.0 {
                heading = -1.0;
            } else if client.position.z < 7.0 {
                heading = 1.0;
            }
            pilot.yaw = if heading > 0.0 { 0.0 } else { 180.0 };
        }
        let (input, yaw, pitch) = pilot.next(rng, i);
        (client.yaw, client.pitch) = (yaw, pitch);
        let idle = cheat.is_none() && using.end.max(server_using.end) <= i;
        if idle && taps == 0 && rng.chance(chance / 4.0) {
            if rng.chance(0.3) {
                taps = 2 + rng.below(8) as usize;
                tap_at = i;
            } else {
                // The client's use goes on a few ticks after the server's ends.
                let length = 5 + rng.below(30) as usize;
                using = i..i + length + rng.below(7) as usize;
                (started, let_go) = (Some(length), false);
                uses += 1;
                server.record.used(uses);
                note(
                    &mut trail,
                    format!(
                        "tick {i}: item used for {length}, by the client until {}",
                        using.end
                    ),
                );
            }
        }
        if idle && taps > 0 && i >= tap_at {
            taps -= 1;
            let length = 1 + rng.below(4) as usize;
            using = i..i + length;
            tap_at = using.end + rng.below(3) as usize;
            (started, let_go) = (Some(length), true);
            tapped_unheard |= unheard > 0;
            uses += 1;
            server.record.used(uses);
            note(
                &mut trail,
                format!("tick {i}: item used for {length} and let go"),
            );
        }
        client.item_use_speed = using.contains(&i).then_some(0.2);
        client.item_use_slows_sprint = using.contains(&i);
        let before = client.position;
        let grounded = client.ground.on_ground;
        if matches!(cheat, Some(Cheat::Hop)) && i >= 20 {
            client.no_jump_delay = 0;
        }
        let glided = client.fall_flying;
        sim.tick(&mut client, |w| w.controlled_simulation_tick(keys(input)))
            .unwrap();
        glide_started |= !glided && client.fall_flying;
        let honest = client.position;
        dump(i, honest, 0.0);
        if i >= 20 && teleport.is_none() {
            let lie = match cheat {
                Some(Cheat::Speed(speed)) if grounded && client.ground.on_ground => {
                    Some(Vec3::new(honest.x, honest.y, before.z + heading * speed))
                }
                Some(Cheat::Fly(speed)) => {
                    let height = if grounded { before.y + 0.5 } else { before.y };
                    Some(Vec3::new(before.x, height, before.z + heading * speed))
                }
                Some(Cheat::Rise(speed)) => Some(Vec3::new(honest.x, before.y + speed, honest.z)),
                Some(Cheat::Boost(times, _)) => Some(Vec3::new(
                    before.x + (honest.x - before.x) * times,
                    honest.y,
                    before.z + (honest.z - before.z) * times,
                )),
                Some(Cheat::Light(less)) if !client.ground.on_ground => {
                    Some(Vec3::new(honest.x, honest.y + less, honest.z))
                }
                Some(Cheat::Bursts(speed, on, off)) if (i - 20) % (on + off) < on => {
                    let height = if grounded { before.y + 0.5 } else { before.y };
                    Some(Vec3::new(before.x, height, before.z + heading * speed))
                }
                _ => None,
            };
            // A lie that would leave the scene is not told.
            if let Some(lie) = lie
                && (2.0..45.0).contains(&lie.x)
                && (2.0..45.0).contains(&lie.z)
                && lie.y < f64::from(ROOF - 3)
            {
                client.position = lie;
            }
        }
        // ServerboundPlayerAbilitiesPacket, heard before the tick's end.
        server.body.flying = client.flying;
        // The server freezes its copy of the player in powder snow as the client freezes itself.
        server.body.ticks_frozen = client.ticks_frozen;
        let p = client.position;
        let ground = u8::from(client.ground.on_ground);
        server
            .record
            .moved(Some([p.x, p.y, p.z]), Some((yaw, pitch)), ground);
        // The cheats that hop or sprint do it without a word to the server.
        let unsaid = matches!(cheat, Some(Cheat::Hop | Cheat::Sprint(_)));
        let sprinting = client.sprinting && !unsaid;
        let said = match (told, cheat) {
            (Some(told), _) => told,
            (None, Some(Cheat::Sprint(_))) => input & !SPRINT,
            (None, _) => input,
        };
        flown.across = flown.across.max((p.x - start.x).hypot(p.z - start.z));
        flown.up = flown.up.max(p.y - start.y);
        server.record.tick_end(said, sprinting);
        unplayed += 1;
        if sprinting != heard_sprint {
            (heard_sprint, server_sprint) = (sprinting, sprinting);
            echo = Some(sprinting);
        }
        // The server hears the tick now, or later with others.
        if unheard > 0 {
            unheard -= 1;
            if unheard > 0 {
                continue;
            }
        }
        let Server {
            record,
            replay,
            body,
            levels,
            config,
        } = &mut server;
        // ServerboundPlayerCommandPacket START_FALL_FLYING, then Player.updateFallFlying: a glide
        // on the ground ends, and the flag goes out with the next tick's data.
        if std::mem::take(&mut glide_started) && !server_glide {
            server_glide = true;
            record.changed(tick, Change::Gliding(true));
            sent.push_back((tick, Change::Gliding(true)));
        }
        if server_glide && client.ground.on_ground {
            (server_glide, glide_end) = (false, Some(tick + 1));
        }
        // The server's own copy of the player glides while its flag says so: a replay that starts
        // again from it (ticks no longer kept) glides on, as the client does.
        body.fall_flying = server_glide;
        if let Some(length) = started.take() {
            // The server starts the use it heard: the item slows to a fifth.
            record.judged(uses, Some((0.2, true)));
            if let_go {
                // Both ends are the client's own: the server's use lasts from when it hears the
                // start to when it hears the end, and not at all when it hears both together.
                server_using = i..using.end.max(i);
                if i > using.start {
                    late_until = late_until.max(server_using.end + 10);
                }
            } else {
                server_using = i..i + length;
                if i > using.start {
                    // The client's use ends when the server says so (LivingEntity.updateUsingItem
                    // completes none on a client), so as much later as the server heard it start.
                    using.end += i - using.start;
                    late_until = server_using.end + 10;
                }
            }
        }
        // The burst's ticks, and the ten before them the replay is unsure of a use for.
        let burst = i.saturating_sub(unplayed + 10)..i + 1;
        let within = |r: &std::ops::Range<usize>| {
            !r.is_empty() && r.start < burst.end && burst.start < r.end
        };
        let tapped = std::mem::take(&mut tapped_unheard);
        let in_burst = unplayed > 1 && (within(&using) || within(&server_using) || tapped);
        if in_burst {
            late_until = late_until.max(using.end.max(server_using.end) + 10);
        }
        let late_use = in_burst || i < late_until;
        body.item_use_speed = server_using.contains(&i).then_some(0.2);
        body.item_use_slows_sprint = server_using.contains(&i);
        let played = replay.catch_up_with(
            record,
            body,
            config.prediction.tolerance,
            config.blatant.speed,
            |b, keys, sprinting| sim.tick(b, |w| w.replayed_tick(keys, sprinting)),
        );
        let Some(over) = played else {
            // The record no longer keeps what wasn't played: the replay starts again where the
            // server has the player.
            *replay = Replay::rebased(body, [p.x, p.y, p.z], record);
            lost_until = i + AFTER;
            note(
                &mut trail,
                format!("tick {i}: {unplayed} ticks no longer kept, the replay starts again"),
            );
            unplayed = 0;
            continue;
        };
        let played = replay.ticks.len().min(std::mem::take(&mut unplayed));
        for (k, tick) in replay
            .ticks
            .iter()
            .skip(replay.ticks.len() - played)
            .enumerate()
        {
            note(
                &mut trail,
                format!("tick {}: {}", i + 1 + k - played, tick.describe()),
            );
        }
        if over.ticks == 0 && over.gross == 0 {
            spin = spin.saturating_sub(1);
            continue;
        }
        // A teleport not yet accepted: nothing counts. A riptide's spin: excused.
        if teleport.is_some() {
            continue;
        }
        if spin > 0 {
            spin -= 1;
            replay.excuse();
            continue;
        }
        // The game excuses a player whose glide the server has, and ticks that aren't gross where
        // the replay glides (Game::guest_replay). Before the two below, as the game knows nothing
        // of them.
        let glides = over.gross == 0
            && over
                .at_worst
                .is_some_and(|p| p.state & Played::GLIDING != 0);
        if server_glide || glides {
            flown.glide += over.ticks;
            replay.excuse();
            continue;
        }
        // The game excuses neither of these two: the ticks after them count as any other.
        if late_use && over.gross == 0 {
            flown.late_use += over.ticks;
            let level = noise.flag(config, Check::Prediction, over.weight, tick);
            if std::env::var_os("ANTICHEAT_FUZZ_NOISE").is_some() {
                println!(
                    "noise late-use tick {i} (VL {:.1}): {} ticks; {}",
                    level.vl,
                    over.ticks,
                    over.at_worst.map(|p| p.describe()).unwrap_or_default()
                );
            }
            flown.noise = flown.noise.max(level.vl);
            // What such a tick leaves the replay off by dies out over the next ticks (slowly on
            // ice): those are put down to it too.
            late_until = late_until.max(i + AFTER);
            continue;
        }
        if cheat.is_none() && i < lost_until && over.gross == 0 {
            flown.lost += over.ticks;
            let level = noise.flag(config, Check::Prediction, over.weight, tick);
            if std::env::var_os("ANTICHEAT_FUZZ_NOISE").is_some() {
                println!(
                    "noise lost-history tick {i} (VL {:.1}): {} ticks; {}",
                    level.vl,
                    over.ticks,
                    over.at_worst.map(|p| p.describe()).unwrap_or_default()
                );
            }
            flown.noise = flown.noise.max(level.vl);
            continue;
        }
        flown.over += over.ticks;
        flown.gross += over.gross;
        if over.ticks > 0 {
            flown.first_over.get_or_insert(i);
        }
        if over.gross > 0 {
            flown.first_gross.get_or_insert(i);
        }
        flown.worst = flown.worst.max(over.worst);
        if flown.first.is_none() {
            flown.first = Some(format!("{over:?}\n{}", Vec::from(trail.clone()).join("\n")));
        }
        let mut verdict = horizon_anticheat::Verdict::default();
        if over.gross > 0 {
            verdict = levels.flag(config, Check::Blatant, over.gross as f32, tick);
            flown.blatant = flown.blatant.max(verdict.vl);
        }
        if over.ticks > 0 {
            let v = levels.flag(config, Check::Prediction, over.weight, tick);
            flown.prediction = flown.prediction.max(v.vl);
            if v.alert {
                flown.prediction_kick.get_or_insert(i);
            }
        }
        if verdict.alert {
            flown.kicked = Some(i);
            break;
        }
        if verdict.restrict {
            // Sent back to where the streak began (Hub::anticheat_prediction).
            flown.setbacks += 1;
            flown.first_setback.get_or_insert(i);
            let back = over.gross_from.unwrap_or(replay.agreed());
            teleport = Some((tick, Vec3::new(back[0], back[1], back[2])));
            record.changed(tick, Change::Teleport);
        }
    }
    flown
}

/// Honest clients flown through every terrain: no tick counts against any of them, so nothing is
/// sent back and no one is kicked.
#[test]
fn an_honest_client_is_never_flagged_wherever_it_goes() {
    let Some(f) = fixture() else {
        return;
    };
    let ticks = steps(240);
    let (mut flights, mut flown_ticks) = (0, 0);
    // Flights with ticks counted against them, and those with ticks an item's use in a burst
    // explains (how many, and the ticks).
    let (mut failed, mut late, mut glides, mut lost) = (Vec::new(), (0, 0u32), 0u32, 0u32);
    let mut noisiest = 0.0_f32;
    for seed in seeds(2) {
        for (t, &terrain) in TERRAINS.iter().enumerate() {
            let mut rng = Rng::new(seed.wrapping_mul(1000).wrapping_add(t as u64));
            let mut sim = Sim {
                f,
                world: scene(f, terrain, &mut rng),
            };
            // Flights of a few hundred ticks, each from a new place.
            let mut left = ticks;
            while left > 0 {
                let length = left.min(200 + rng.below(200) as usize);
                left -= length;
                let glider = terrain == Terrain::Sky;
                let mut at = sim.place(&mut rng);
                if glider {
                    at.y = f64::from(ROOF - 4);
                }
                let kit = if rng.chance(0.5) {
                    Kit::some(&mut rng)
                } else {
                    Kit::default()
                };
                let flight = Flight {
                    start: at,
                    ticks: length,
                    glider,
                    steep: matches!(terrain, Terrain::Sky | Terrain::Water),
                    chance: 0.03,
                    cheat: None,
                    told: None,
                    kick: None,
                    kit,
                };
                let flown = fly(&mut sim, &mut rng, &flight);
                flights += 1;
                flown_ticks += flown.ticks;
                late = (
                    late.0 + u32::from(flown.late_use > 0),
                    late.1 + flown.late_use,
                );
                glides += flown.glide;
                lost += flown.lost;
                noisiest = noisiest.max(flown.noise);
                if flown.over > 0 || flown.gross > 0 {
                    failed.push(format!(
                        "seed {seed}, {terrain:?}, flight {flights} from {at:?} with {kit:?}: {} ticks over (worst {:.3}), {} gross, blatant VL {}, prediction VL {}, {} setbacks, kicked {:?}\n{}",
                        flown.over,
                        flown.worst,
                        flown.gross,
                        flown.blatant,
                        flown.prediction,
                        flown.setbacks,
                        flown.kicked,
                        flown.first.unwrap_or_default()
                    ));
                }
            }
        }
    }
    println!(
        "honest: {flights} flights, {flown_ticks} ticks ({ticks} a terrain and seed); in {} of them, {} ticks off by an item's use in a burst (never gross); {glides} ticks off in a glide, excused as the game does; {lost} ticks off soon after a start from lost history (never gross); the prediction level those ticks come to in a flight is {noisiest:.1} at most",
        late.0, late.1
    );
    let shown = std::env::var("ANTICHEAT_FUZZ_SHOW").map_or(1, |n| n.parse().unwrap());
    assert!(
        failed.is_empty(),
        "{} of {flights} flights have ticks counted against an honest client\n{}",
        failed.len(),
        failed
            .iter()
            .take(shown)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// Under a two-block ceiling on blue ice, a vanilla client that holds jump hops once in ten ticks,
/// and one that taps it hops as soon as it lands: both are played again exactly, at any speed the
/// ice gives them.
#[test]
fn hops_under_a_low_ceiling_on_ice_are_played_again_exactly() {
    let Some(f) = fixture() else {
        return;
    };
    for held in [true, false] {
        let mut sim = Sim {
            f,
            world: room(f, "minecraft:blue_ice", Some(2)),
        };
        let resources = &f.motion;
        let at = Vec3::new(23.5, f64::from(FLOOR), 3.5);
        let mut client = PlayerMotion::new(resources, at).unwrap();
        client.client_side = true;
        let body = PlayerMotion::new(resources, at).unwrap();
        let mut record = Record::default();
        record.teleported([at.x, at.y, at.z], false);
        let mut replay = Replay::new(&body, &record.take_restart().unwrap());
        let (mut hops, mut fastest) = (0, 0.0_f64);
        for i in 0..38u64 {
            record.pinged(i);
            record.pong(i, i);
            let input = if held || i % 3 != 2 {
                FORWARD | SPRINT | JUMP
            } else {
                FORWARD | SPRINT
            };
            let before = client.position;
            sim.tick(&mut client, |w| w.controlled_simulation_tick(keys(input)))
                .unwrap();
            let p = client.position;
            hops += u32::from(p.y - before.y > 0.19);
            fastest = fastest.max((p.z - before.z).abs());
            let ground = u8::from(client.ground.on_ground);
            record.moved(Some([p.x, p.y, p.z]), Some((0.0, 0.0)), ground);
            record.tick_end(input, client.sprinting);
            let over = replay
                .catch_up(&record, &body, 0.03, |b, keys, sprinting| {
                    sim.tick(b, |w| w.replayed_tick(keys, sprinting))
                })
                .unwrap();
            let played = replay.ticks.back().unwrap();
            assert!(
                over == Over::default() && played.offset <= EXACT,
                "held {held}, tick {i}: {over:?}, {}",
                played.describe()
            );
        }
        // Held: ticks 0, 10, 20 and 30. Tapped: every third tick.
        assert_eq!(hops, if held { 4 } else { 12 }, "held {held}");
        assert!(
            fastest > if held { 0.4 } else { 0.6 },
            "held {held}: {fastest}"
        );
        println!(
            "blue ice under two blocks, jump held {held}: {hops} hops, {fastest:.3} a tick at most"
        );
    }
}

/// Clients that lie about where their ticks end, at any speed from the blatant check's own up to
/// what the server's speed limit refuses (10 blocks a tick): each is sent back, then kicked, within
/// seconds.
#[test]
fn a_lying_client_is_sent_back_then_kicked() {
    let Some(f) = fixture() else {
        return;
    };
    let trials = (steps(240) / 120).max(2);
    let (mut flown_all, mut slowest, mut held) = (0, 0, 0);
    for seed in seeds(2) {
        let mut rng = Rng::new(seed ^ 0xC4EA7);
        // Two blocks of room for the client that hops, the open scene for the others.
        let mut low = Sim {
            f,
            world: room(f, "minecraft:stone", Some(2)),
        };
        let mut open = Sim {
            f,
            world: room(f, "minecraft:stone", None),
        };
        for trial in 0..trials {
            // A walk at 0.2158 a tick: from 0.5 on, the lie is 0.25 over it. Half of the lies
            // are faster than the rules once counted (1.5 on the ground, 3.5 in the air).
            let fast = trial % 2 == 1;
            let cheats = [
                Cheat::Speed(if fast {
                    rng.range(1.5, 9.5)
                } else {
                    rng.range(0.5, 1.5)
                }),
                Cheat::Fly(if fast {
                    rng.range(3.5, 9.5)
                } else {
                    rng.range(0.95, 3.5)
                }),
                Cheat::Rise(if fast {
                    rng.range(3.5, 7.9)
                } else {
                    rng.range(0.7, 3.5)
                }),
                Cheat::Hop,
            ];
            for cheat in cheats {
                let at = Vec3::new(rng.range(10.0, 36.0), f64::from(FLOOR), 4.0);
                let scene = if matches!(cheat, Cheat::Hop) {
                    &mut low
                } else {
                    &mut open
                };
                let flight = Flight {
                    start: at,
                    ticks: 700,
                    glider: false,
                    steep: false,
                    chance: 0.0,
                    cheat: Some(cheat),
                    told: None,
                    kick: None,
                    kit: Kit::default(),
                };
                let flown = fly(scene, &mut rng, &flight);
                flown_all += 1;
                let what = format!("seed {seed}, trial {trial}, {cheat:?} from {at:?}: {flown:?}");
                if matches!(cheat, Cheat::Hop) && flown.kicked.is_none() {
                    // A hop is gross on its takeoff only: sent back at each few, the level decays
                    // between them and may stay under the kick's for the whole flight.
                    assert!(flown.setbacks >= 10, "{what}");
                    held += 1;
                    continue;
                }
                let kicked = flown
                    .kicked
                    .unwrap_or_else(|| panic!("never kicked: {what}"));
                assert!(
                    flown.setbacks >= 1 && flown.first_setback.unwrap() < kicked,
                    "{what}"
                );
                slowest = slowest.max(kicked);
            }
        }
    }
    println!(
        "lying: {flown_all} clients, {} kicked (the slowest at tick {slowest}), {held} that hop sent back 10 times or more",
        flown_all - held
    );
}

/// The blatant rules on any tick at all: nothing in water, gliding, swimming, flying or riding is
/// gross; a ground tick is gross only with the replay on the ground, and with no direction key told
/// it is a slide until the slides come to more than 6 blocks; an air tick is gross only with the
/// replay in the air; a tick that agrees with the replay never is, however far it went; a lower
/// `speed` never clears a tick; and no number breaks them.
#[test]
fn the_blatant_rules_hold_on_any_tick() {
    let numbers = [
        0.0,
        1.0e-9,
        0.03,
        0.2,
        0.22,
        0.25,
        0.42,
        0.55,
        0.6,
        0.65,
        1.5,
        3.5,
        3.92,
        8.0,
        1.0e9,
        f64::INFINITY,
        f64::NAN,
    ];
    let excluded =
        Played::WATER | Played::GLIDING | Played::SWIMMING | Played::FLYING | Played::RIDING;
    let (mut ground, mut air) = (0u32, 0u32);
    for seed in seeds(8) {
        let mut rng = Rng::new(seed);
        for step in 0..steps(20_000).max(20_000) {
            let number = |rng: &mut Rng| {
                let n = if rng.chance(0.5) {
                    rng.pick(&numbers)
                } else {
                    rng.range(0.0, 4.0)
                };
                if rng.chance(0.5) { -n } else { n }
            };
            let off = [number(&mut rng), number(&mut rng), number(&mut rng)];
            let client = [number(&mut rng), number(&mut rng), number(&mut rng)];
            let played = Played {
                offset: (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt(),
                candidate: rng.below(16) as u8,
                ground: rng.chance(0.5),
                off,
                moved: (client[0] * client[0] + client[1] * client[1] + client[2] * client[2])
                    .sqrt(),
                client,
                state: if rng.chance(0.6) {
                    rng.pick(&[
                        0,
                        Played::GROUND,
                        Played::SPRINTING,
                        Played::GROUND | Played::SPRINTING,
                        Played::SNEAKING,
                    ])
                } else {
                    rng.below(256) as u8
                },
                input: rng.below(128) as u8,
                at: [number(&mut rng), number(&mut rng), number(&mut rng)],
                velocity: [number(&mut rng), number(&mut rng), number(&mut rng)],
            };
            let speed = rng.pick(&[0.05, 0.25, 0.3, 1.0]);
            let (g, a) = (
                is_gross_ground_speed(&played, speed),
                is_gross_air_fly(&played, speed),
            );
            let at = format!("seed {seed}, step {step}: {played:?}");
            if played.state & excluded != 0 {
                assert!(!g && !a, "{at}");
            }
            let on_ground = played.state & Played::GROUND != 0;
            assert!(!g || on_ground, "{at}");
            if g {
                let before = rng.range(0.0, 8.0);
                let mut slid = before;
                let slide = is_slide(&played, &mut slid);
                if played.input & 0b1111 != 0 {
                    assert!(!slide && slid == before, "{at}");
                } else {
                    assert!(slid >= before + speed && slide == (slid <= SLIDE), "{at}");
                }
            }
            assert!(!a || !on_ground, "{at}");
            // The same tick agreeing with the replay.
            let agreed = Played {
                offset: 0.0,
                off: [0.0; 3],
                ..played
            };
            assert!(
                !is_gross_ground_speed(&agreed, speed) && !is_gross_air_fly(&agreed, speed),
                "{at}"
            );
            // A stricter speed flags no more ticks.
            assert!(!is_gross_ground_speed(&played, speed + 0.1) || g, "{at}");
            assert!(!is_gross_air_fly(&played, speed + 0.1) || a, "{at}");
            ground += u32::from(g);
            air += u32::from(a);
        }
    }
    assert!(
        ground > 0 && air > 0,
        "{ground} gross on the ground, {air} in the air"
    );
}
