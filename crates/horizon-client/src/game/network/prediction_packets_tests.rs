//! The movement prediction against a client that only talks to the server in packets: a body
//! flown by the client's movement code in its own copy of the world sends what a client sends
//! (its keys, its sprint, its moves, the end of each tick, its pongs, its teleport accepts, its
//! item uses), through the hub's inbox, to a real server (`Game::tick_lan`). Everything the
//! server decides about that player is the server's own: the item in use and its slowdown, the
//! Riptide spin, the excuses, the setbacks. The fuzz in `lan::prediction` scripts those.
//!
//! Seeded: `ANTICHEAT_FUZZ_SEEDS` (comma-separated) and `ANTICHEAT_FUZZ_STEPS` (client ticks a
//! flight) choose other and longer runs; `ANTICHEAT_FUZZ_SHOW` how many failures are printed.

use super::Game;
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::{
    block_entity_anim::Shulker,
    chunk::Chunk,
    first_person::Hand,
    items::ItemStack,
    lan::{Out, PlayerSender, guest::InboxItem},
    motion::{MotionWorld, PlayerMotion},
    sprint::Keys,
    world::World,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::adapter::ServerVersion;
use horizon_protocol::packets::play::{self, Clientbound as C, Serverbound as S};
use horizon_world::entity_move::MoverType;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, mpsc};

pub(super) const CONN: u32 = 1;

pub(super) const FORWARD: u8 = 1;
pub(super) const BACKWARD: u8 = 2;
pub(super) const LEFT: u8 = 4;
pub(super) const RIGHT: u8 = 8;
pub(super) const JUMP: u8 = 16;
pub(super) const SHIFT: u8 = 32;
pub(super) const SPRINT: u8 = 64;

/// Where a player stands on the scene's floor, and the scene's far edge.
pub(super) const FLOOR: i32 = 64;
pub(super) const EDGE: i32 = 47;

/// xorshift64*: a fixed stream, so a failure reruns the same inputs.
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(super) fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    pub(super) fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(super) fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.unit() * (hi - lo)
    }

    pub(super) fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}

pub(super) fn seeds(default: usize) -> Vec<u64> {
    let given: Vec<u64> = std::env::var("ANTICHEAT_FUZZ_SEEDS")
        .ok()
        .map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect())
        .unwrap_or_default();
    if given.is_empty() {
        [1, 2, 3, 5, 8, 13, 0xC0_FFEE, 0x5EED_2026][..default.min(8)].to_vec()
    } else {
        given
    }
}

pub(super) fn steps(default: usize) -> usize {
    std::env::var("ANTICHEAT_FUZZ_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// What the scene is made of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Terrain {
    /// Stone, with blocks to run into and jump on.
    Flat,
    /// Full blocks, slabs and stairs in steps of three: a climb with the jump held.
    Steps,
    /// A pool three deep, and its shore.
    Water,
    /// Ice in patches.
    Ice,
}

pub(super) const TERRAINS: [Terrain; 4] =
    [Terrain::Flat, Terrain::Steps, Terrain::Water, Terrain::Ice];

/// The blocks of a scene of `terrain`, each given to `put`: a floor with walls and a roof around
/// it, so nothing flown here leaves it.
pub(super) fn blocks(terrain: Terrain, rng: &mut Rng, put: &mut dyn FnMut(i32, i32, i32, &str)) {
    for x in 0..=EDGE {
        for z in 0..=EDGE {
            for y in FLOOR - 4..FLOOR {
                put(x, y, z, "minecraft:stone");
            }
            put(x, FLOOR + 24, z, "minecraft:stone");
            if x == 0 || z == 0 || x == EDGE || z == EDGE {
                for y in FLOOR..FLOOR + 24 {
                    put(x, y, z, "minecraft:stone");
                }
            }
        }
    }
    match terrain {
        Terrain::Flat => {
            for _ in 0..40 {
                let (x, z) = (2 + rng.below(44) as i32, 2 + rng.below(44) as i32);
                for y in FLOOR..FLOOR + 1 + rng.below(2) as i32 {
                    put(x, y, z, "minecraft:stone");
                }
            }
        }
        Terrain::Steps => {
            for px in (1..EDGE).step_by(3) {
                for pz in (1..EDGE).step_by(3) {
                    let top = [
                        None,
                        None,
                        Some("minecraft:smooth_stone_slab"),
                        Some("minecraft:stone"),
                        Some("minecraft:stone_stairs"),
                    ][rng.below(5) as usize];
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
        Terrain::Water => {
            for x in 8..40 {
                for z in 8..40 {
                    for y in FLOOR - 3..FLOOR {
                        put(x, y, z, "minecraft:water");
                    }
                }
            }
        }
        Terrain::Ice => {
            for px in (1..EDGE).step_by(6) {
                for pz in (1..EDGE).step_by(6) {
                    let name = [
                        "minecraft:blue_ice",
                        "minecraft:packed_ice",
                        "minecraft:ice",
                        "minecraft:stone",
                    ][rng.below(4) as usize];
                    for x in px..(px + 6).min(EDGE) {
                        for z in pz..(pz + 6).min(EDGE) {
                            put(x, FLOOR - 1, z, name);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn keys(input: u8) -> Keys {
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

/// The live server's thresholds for the blatant check; the prediction only logs, as there.
pub(super) fn live(log: &std::path::Path) -> horizon_anticheat::Config {
    let mut c = horizon_anticheat::Config {
        log: log.to_str().unwrap().to_owned(),
        ..Default::default()
    };
    c.alerts = false;
    // The replay's share of a tick is wall clock too.
    (
        c.budget.max_replay_ticks_per_server_tick,
        c.budget.max_tick_budget_us,
    ) = (0, 0);
    // A flight is judged from its first tick, inside what a join or a teleport is given.
    c.grace = horizon_anticheat::GraceConfig {
        join_ms: 0.0,
        respawn_ms: 0.0,
        teleport_ms: 0.0,
        dimension_change_ms: 0.0,
        gamemode_change_ms: 0.0,
        chunk_load_ms: 0.0,
        server_lag_ms: 0.0,
        knockback_ms: 0.0,
        vehicle_transition_ms: 0.0,
    };
    // The timer measures the wall clock: a test ticks as fast as it can.
    c.timer.enabled = false;
    c.prediction.mode = horizon_anticheat::CheckMode::LogOnly;
    (c.prediction.restrict, c.prediction.alert) = (1.0e9, 1.0e9);
    c.blatant.mode = horizon_anticheat::CheckMode::FlagAndTemporaryRestriction;
    (c.blatant.restrict, c.blatant.alert) = (12.0, 12.0);
    c.blatant.min_samples = 1;
    c.blatant.decay = 0.3;
    c.blatant.speed = 0.25;
    c
}

/// How a bench's server runs: the client hears it `lag` of its ticks late, and the prediction
/// check runs (the live server's settings) or is off, the blatant check alone judging the replay.
/// `older`: the client is a 1.21.1 one, whose ticks end with its moves and not by a packet.
#[derive(Clone, Copy, Debug)]
pub(super) struct Server {
    pub(super) lag: u64,
    pub(super) prediction: bool,
    pub(super) older: bool,
}

/// The live server's, heard at once.
pub(super) const LIVE: Server = Server {
    lag: 0,
    prediction: true,
    older: false,
};

/// What a client does on a tick besides its keys, before the tick's move as a click is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    /// The use key pressed with what `hand` holds (ServerboundUseItemPacket).
    Use(Hand),
    /// The use key let go (ServerboundPlayerActionPacket RELEASE_USE_ITEM).
    Release,
    /// Another hotbar slot (ServerboundSetCarriedItemPacket). The client goes on using the item
    /// only where the slot holds the same one (`LivingEntity.updatingUsingItem`).
    Slot(u8),
    /// The hands swapped (ServerboundPlayerActionPacket SWAP_ITEM_WITH_OFFHAND): the main hand
    /// holds what the off hand did, and the use stops. With something in the off hand, once the
    /// server's slots say so.
    Swap,
    /// The server's, not the client's: what the main hand holds is taken (a command, a plugin),
    /// and the client stops using it. Here it hears so at once.
    Taken,
    /// The server's: a copy of what the main hand holds put in this hotbar slot.
    Stocked(u8),
    /// The server's: this put in this hotbar slot.
    Put(u8, Held),
    /// The server's: an elytra put on the player's chest, or taken off it.
    Elytra(bool),
    /// The server's: the cells from one corner to the other set to a block (another player's
    /// bucket, a piston), before the tick. The client has them when the packets reach it.
    Fill([i32; 3], [i32; 3], &'static str),
}

/// What the client holds in the hand it uses, as far as its movement goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Held {
    /// Food: slowed to a fifth while it eats, no sprint.
    Food,
    /// A Riptide trident of this level: slowed while it charges, launched when let go wet after
    /// ten ticks.
    Riptide(u8),
    /// The same, one use from breaking: a vanilla client doesn't raise it (`TridentItem.use`).
    Worn(u8),
    /// A shield: slowed to a fifth while it is raised, until let go.
    Shield,
    /// A spear: its use doesn't slow the client, which sprints on (`use_effects`).
    Spear,
    /// Food whose stack has `use_effects` of its own: slowed to half, sprinting on.
    HalfSpeed,
    /// A firework rocket: used in a glide, it boosts the glider.
    Rocket,
}

impl Held {
    /// What the client's movement takes of its use: the speed, and whether it may sprint.
    fn slowed(self) -> (f32, bool) {
        match self {
            Self::Spear => (1.0, false),
            Self::HalfSpeed => (0.5, false),
            _ => (0.2, true),
        }
    }
}

/// A lie about where a tick ended.
#[derive(Clone, Copy, Debug)]
pub(super) enum Lie {
    /// This far up, off the ground, on every tick the jump key is told: a jump in the air.
    AirJump(f64),
    /// A launch the client never charged: this velocity added on one tick.
    Launch(usize, [f64; 3]),
    /// An item in use that doesn't slow it.
    NoSlow,
    /// In the air on every tick that is a multiple of this: up as a jump is, and the move says
    /// it stands on the ground.
    GroundClaim(u64),
    /// Held here, on nothing, saying it stands on the ground.
    Stand(Vec3),
}

/// When a client's Riptide trident launches it: wet only, after this many ticks of charge, with
/// the level's strength this many times. A vanilla client's is `(true, 10, 1.0)`.
pub(super) type LaunchRule = (bool, u32, f64);

/// The client's copy of an entity it can stand on.
pub(super) struct Copy {
    /// Where the server last said it is (`VecDeltaCodec`'s base).
    base: [f64; 3],
    pub(super) at: Vec3,
    /// `InterpolationHandler`: the ticks left to reach `base`.
    steps: u32,
}

/// The box a lid sweeps in a tick and how far it moves who is in it.
pub(super) type LidPush = (Aabb, Vec3);

/// The client's speed along x and z where a block pushes it out.
pub(super) type Push = fn(&World, Vec3) -> [Option<f64>; 2];

/// One client and the server it plays on.
pub(super) struct Bench {
    /// The boats the server sent the client, by id.
    pub(super) boats: BTreeMap<i32, Copy>,
    pub(super) client: PlayerMotion,
    /// The client's own copy of the world: what the server sent it.
    world: World,
    rx: mpsc::Receiver<Out>,
    _dir: tempfile::TempDir,
    log: std::path::PathBuf,
    config: horizon_anticheat::Config,
    /// Client ticks ended.
    pub(super) ticks: u64,
    /// Client ticks a server packet waits before the client handles it.
    pub(super) lag: u64,
    pub(super) waiting: VecDeque<(u64, C)>,
    /// Client ticks its answer to a ping waits after it handled it (a client that keeps them back).
    pub(super) pong_lag: u64,
    pub(super) pongs: VecDeque<(u64, horizon_protocol::packets::configuration::Ping)>,
    /// The client sends no tick end of its own ([`Server::older`]).
    older: bool,
    /// What the client last told the server.
    told_input: u8,
    told_sprint: bool,
    told_ground: bool,
    told_glide: bool,
    told_at: Vec3,
    told_look: (f32, f32),
    reminder: u32,
    /// The item use under way on the client: what, and its ticks so far.
    pub(super) held: Option<Held>,
    pub(super) using: Option<u32>,
    /// The hotbar slot the client has selected, what each slot holds, and the item in use.
    slot: usize,
    hotbar: [Option<Held>; 9],
    use_of: Option<Held>,
    /// The use under way is the off hand's, and what that holds.
    use_off: bool,
    pub(super) offhand: Option<Held>,
    /// The use key is down: a use with it up is let go at the next tick, however it started.
    key: Option<Hand>,
    /// It uses again while the key stays down (`Minecraft.handleKeybinds`), after this many ticks
    /// (`rightClickDelay`).
    pub(super) repeats: bool,
    click_delay: u8,
    /// The client tick until which its shield is on cooldown.
    cooling: u64,
    /// The hands are swapped once the server's slots come.
    swapping: bool,
    /// The client ticks block changes from the server reached the client on.
    pub(super) heard_blocks: Vec<u64>,
    pub(super) wet: bool,
    pub(super) rule: LaunchRule,
    /// `LocalPlayer.moveTowardsClosestSpace` as the test has it, from the client's own blocks.
    pub(super) push: Option<Push>,
    /// The rockets the client has attached to itself, by id.
    pub(super) rockets: BTreeSet<i32>,
    /// Client ticks ended gliding, and with a rocket.
    pub(super) glided: u32,
    pub(super) boosted: u32,
    /// Counts for the report.
    pub(super) teleports: u32,
    pub(super) launches: u32,
    pub(super) excused: u32,
    pub(super) played: u32,
    pub(super) server_uses: u32,
    pub(super) spins: u32,
    ignored: BTreeMap<String, u32>,
    /// The levels after the last server tick, and the server ticks either rose on.
    vl: (f32, f32),
    pub(super) prediction_ticks: Vec<u64>,
    pub(super) blatant_ticks: Vec<u64>,
    server_ticks: u64,
}

impl Bench {
    /// A server with the scene `build` gives, one player at `start` who has accepted its first
    /// teleport, and that player's client with the same blocks.
    pub(super) fn new(
        game: &mut Game<'_>,
        build: &mut dyn FnMut(&mut dyn FnMut(i32, i32, i32, &str)),
        start: Vec3,
    ) -> Self {
        open_to_lan(game);
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("anticheat.log");
        let config = live(&log);
        game.lan.as_mut().unwrap().hub.set_anticheat(config.clone());
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        let mut world = World::new(air, 0);
        let mut chunks = Vec::new();
        for cx in -1..=3 {
            for cz in -1..=3 {
                game.streaming
                    .insert_remote(&mut game.world, Chunk::empty(cx, cz));
                let mut chunk = Chunk::empty(cx, cz);
                chunk.lit = true;
                world.chunks.insert((cx, cz), Arc::new(chunk));
                chunks.push((cx, cz));
            }
        }
        let mut placed = Vec::new();
        build(&mut |x, y, z, name| placed.push((x, y, z, name.to_owned())));
        for (x, y, z, name) in placed {
            let state = game
                .pack
                .assets
                .registry
                .default_state(&name)
                .unwrap_or_else(|| panic!("no block {name}"));
            game.world.set(x, y, z, state).unwrap();
            world.set(x, y, z, state).unwrap();
        }
        // The scene is there before the player: nothing of it is a change still to be sent.
        game.world.block_log = None;
        game.world.block_log_held.clear();
        let (tx, rx) = mpsc::channel();
        let mut player = guest(CONN);
        player.sender = PlayerSender::new(tx, Arc::default());
        player.position = [start.x, start.y, start.z];
        (player.loaded, player.loading, player.load_timeout) = (true, false, 0);
        // No fall here ends the flight: a dead player doesn't move.
        player.abilities.invulnerable = true;
        player.motion = Some(Box::new(PlayerMotion::new(game.motion, start).unwrap()));
        player.sent_chunks.extend(chunks);
        let id = player.entity_id;
        game.lan.as_mut().unwrap().hub.guests.push(player);
        let mut client = PlayerMotion::new(game.motion, start).unwrap();
        // The packets about the player itself carry the server's id for it.
        client.entity_id = id;
        client.client_side = true;
        client.server_owns_glide = true;
        client.invulnerable = true;
        let mut bench = Self {
            boats: BTreeMap::new(),
            client,
            world,
            rx,
            _dir: dir,
            log,
            config,
            ticks: 0,
            lag: 0,
            waiting: VecDeque::new(),
            pong_lag: 0,
            older: false,
            pongs: VecDeque::new(),
            told_input: 0,
            told_sprint: false,
            told_ground: false,
            told_glide: false,
            told_at: start,
            told_look: (0.0, 0.0),
            reminder: 0,
            held: None,
            using: None,
            slot: 0,
            hotbar: [None; 9],
            use_of: None,
            use_off: false,
            offhand: None,
            key: None,
            repeats: false,
            click_delay: 0,
            cooling: 0,
            swapping: false,
            heard_blocks: Vec::new(),
            wet: false,
            rule: (true, 10, 1.0),
            push: None,
            rockets: BTreeSet::new(),
            glided: 0,
            boosted: 0,
            teleports: 0,
            launches: 0,
            excused: 0,
            played: 0,
            server_uses: 0,
            spins: 0,
            ignored: BTreeMap::new(),
            vl: (0.0, 0.0),
            prediction_ticks: Vec::new(),
            blatant_ticks: Vec::new(),
            server_ticks: 0,
        };
        // The join's teleport: the replay starts where the client accepts it.
        let hub = &mut game.lan.as_mut().unwrap().hub;
        let i = hub.guests.iter().position(|g| g.conn == CONN).unwrap();
        hub.teleport(i, Some([start.x, start.y, start.z]));
        bench.server_tick(game);
        // The client comes to rest where it joined.
        for _ in 0..15 {
            bench.client_tick(game, 0, 0.0, 0.0, None, None);
            bench.server_tick(game);
        }
        bench
    }

    /// The anticheat's settings, changed from the live server's.
    pub(super) fn configure(
        &mut self,
        game: &mut Game<'_>,
        edit: impl FnOnce(&mut horizon_anticheat::Config),
    ) {
        edit(&mut self.config);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_anticheat(self.config.clone());
    }

    /// The server's stack of `held`.
    fn stack(game: &Game<'_>, held: Held) -> ItemStack {
        match held {
            Held::Shield => ItemStack::new("minecraft:shield", 1),
            Held::Food => ItemStack::new("minecraft:bread", 64),
            Held::Spear => ItemStack::new("minecraft:wooden_spear", 1),
            Held::Rocket => ItemStack::new("minecraft:firework_rocket", 64),
            Held::HalfSpeed => {
                let effects = "{can_sprint:1b,speed_multiplier:0.5f}";
                let (effects, _) = horizon_core::nbt::parse_snbt(effects).unwrap();
                let mut bread = Self::stack(game, Held::Food);
                let data = bread.data_mut();
                data.set_other("minecraft:use_effects", Some(effects));
                bread
            }
            Held::Riptide(level) | Held::Worn(level) => {
                let mut trident = ItemStack::new("minecraft:trident", 1);
                trident.enchant("minecraft:riptide", u32::from(level));
                if matches!(held, Held::Worn(_)) {
                    let max = game
                        .res
                        .items()
                        .get("minecraft:trident")
                        .unwrap()
                        .max_damage;
                    trident.damage = max - 1;
                }
                trident
            }
        }
    }

    /// What the player holds, on the server: in its main hand, or its other.
    pub(super) fn give(&mut self, game: &mut Game<'_>, held: Held, hand: Hand) {
        let stack = Self::stack(game, held);
        let selected = game
            .lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(CONN, |g| {
                if hand == Hand::Off {
                    g.offhand = Some(stack);
                } else {
                    let selected = g.selected;
                    g.inventory[selected] = Some(stack);
                }
                // Hungry, so food can be eaten.
                g.food = 10;
                g.selected
            })
            .unwrap();
        self.held = Some(held);
        if hand == Hand::Off {
            self.offhand = Some(held);
        }
        if hand == Hand::Main {
            self.slot = selected;
            self.hotbar[selected] = Some(held);
        }
    }

    /// What the client's main hand holds of `held`.
    fn holding(&self) -> Option<Held> {
        self.hotbar[self.slot]
    }

    fn send(game: &mut Game<'_>, packet: S) {
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(CONN, |g| g.inbox.push_back(InboxItem::Packet(packet, None)))
            .unwrap();
    }

    /// One server tick, and what it sent the client put on its way.
    pub(super) fn server_tick(&mut self, game: &mut Game<'_>) {
        let anticheat = game.lan.as_mut().unwrap().hub.anticheat.as_mut().unwrap();
        let now = self.server_ticks as f64 * 50.0;
        anticheat.set_test_clock_ms(now);
        game.tick_lan(false);
        // The level's rockets, which tick_lan leaves out.
        game.tick_rockets();
        self.server_ticks += 1;
        let bodies: Vec<Vec<u8>> = self
            .rx
            .try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            })
            .collect();
        for body in bodies {
            let mut r = horizon_protocol::buf::Reader::new(&body);
            let Ok(id) = r.varint() else { continue };
            if let Ok(packet) = C::decode(id, r.rest()) {
                self.waiting.push_back((self.ticks + self.lag, packet));
            }
        }
        let host = game.lan.as_ref().unwrap();
        let Some(g) = host.hub.guest(CONN) else {
            return;
        };
        if let Some(replay) = g.replay.as_deref() {
            self.played += 1;
            self.excused += u32::from(replay.excused());
        }
        self.server_uses += u32::from(host.play.get(&CONN).is_some_and(|p| p.using().is_some()));
        self.spins += u32::from(
            g.motion
                .as_deref()
                .is_some_and(|m| m.auto_spin_attack_ticks > 0),
        );
        let vl = (
            g.anticheat
                .vl_at(&self.config, horizon_anticheat::Check::Prediction, now),
            g.anticheat
                .vl_at(&self.config, horizon_anticheat::Check::Blatant, now),
        );
        if vl.0 > self.vl.0 + 1.0e-4 {
            self.prediction_ticks.push(self.server_ticks);
        }
        if vl.1 > self.vl.1 + 1.0e-4 {
            self.blatant_ticks.push(self.server_ticks);
        }
        self.vl = vl;
    }

    /// The client handles what the server sent it by now, in order.
    pub(super) fn handle(&mut self, game: &mut Game<'_>) {
        while self
            .pongs
            .front()
            .is_some_and(|(due, _)| *due <= self.ticks)
        {
            let (_, pong) = self.pongs.pop_front().unwrap();
            Self::send(game, S::Pong(pong));
        }
        while let Some((due, _)) = self.waiting.front()
            && *due <= self.ticks
        {
            let (_, packet) = self.waiting.pop_front().unwrap();
            match packet {
                C::Ping(p) if self.pong_lag > 0 => {
                    self.pongs.push_back((self.ticks + self.pong_lag, p));
                }
                C::Ping(p) => Self::send(game, S::Pong(p)),
                C::PlayerPosition(p) => {
                    let rel = |bit: i32| p.relatives & bit != 0;
                    let c = &mut self.client;
                    let at = Vec3::new(
                        p.position[0] + if rel(1) { c.position.x } else { 0.0 },
                        p.position[1] + if rel(2) { c.position.y } else { 0.0 },
                        p.position[2] + if rel(4) { c.position.z } else { 0.0 },
                    );
                    use play::relative::{DELTA_X, DELTA_Y, DELTA_Z};
                    if p.relatives & (DELTA_X | DELTA_Y | DELTA_Z) == 0 {
                        c.velocity = Vec3::new(p.delta[0], p.delta[1], p.delta[2]);
                    }
                    (c.position, c.old_position) = (at, at);
                    self.teleports += 1;
                    let (yaw, pitch) = (c.yaw, c.pitch);
                    Self::send(
                        game,
                        S::AcceptTeleportation(play::AcceptTeleportation {
                            id: p.teleport,
                            x: at.x,
                            y: at.y,
                            z: at.z,
                            yaw,
                            pitch,
                        }),
                    );
                    Self::send(
                        game,
                        S::MovePlayerPosRot(play::MovePlayerPosRot {
                            x: at.x,
                            y: at.y,
                            z: at.z,
                            yaw,
                            pitch,
                            flags: 0,
                        }),
                    );
                    (self.told_at, self.told_look, self.told_ground) = (at, (yaw, pitch), false);
                    self.reminder = 0;
                }
                C::SetEntityMotion(p) if p.id == self.client.entity_id => {
                    self.client.velocity = Vec3::new(p.velocity[0], p.velocity[1], p.velocity[2]);
                }
                // Entity.DATA_SHARED_FLAGS_ID, as the server has the player: its sprinting bit is
                // the client's from then (ClientPacketListener.handleSetEntityData), though it
                // may have ended that sprint since.
                C::SetEntityData(p) if p.id == self.client.entity_id => {
                    if let Some(&(_, _, horizon_protocol::entity_data::Value::Byte(flags))) =
                        p.values.iter().find(|v| v.0 == 0)
                    {
                        self.client.sprinting = flags & 0x08 != 0;
                        // Its gliding bit: only the server ends a client's glide.
                        self.client.fall_flying = flags < 0;
                        self.told_glide = flags < 0;
                    }
                    // LocalPlayer.onSyncedDataUpdated(DATA_LIVING_ENTITY_FLAGS): the server's
                    // flags start a use the client isn't in, and stop one it is.
                    if let Some(&(_, _, horizon_protocol::entity_data::Value::Byte(flags))) =
                        p.values.iter().find(|v| v.0 == 8)
                    {
                        let off = flags & 2 != 0;
                        let item = if off { self.offhand } else { self.holding() };
                        if flags & 1 == 0 {
                            self.using = None;
                        } else if self.using.is_none() && item.is_some() {
                            (self.using, self.use_of, self.use_off) = (Some(0), item, off);
                        }
                    }
                }
                C::Cooldown(p) if p.group == "minecraft:shield" => {
                    self.cooling = self.ticks + p.duration as u64;
                }
                // The off hand's slot after a swap.
                C::ContainerSetSlot(p) if self.swapping && p.container == 0 && p.slot == 45 => {
                    self.swapping = false;
                    let used = |b: &Self| if b.use_off { b.offhand } else { b.holding() };
                    let before = used(self);
                    (self.hotbar[self.slot], self.offhand) = (self.offhand, self.holding());
                    if used(self) != before {
                        self.using = None;
                    }
                }
                // FireworkRocketEntity.DATA_ATTACHED_TO_TARGET: the glider's id plus 1.
                C::SetEntityData(p)
                    if p.values.iter().any(|v| {
                        v.0 == 9
                            && matches!(v.2, horizon_protocol::entity_data::Value::Id(id)
                                if id == self.client.entity_id + 1)
                    }) =>
                {
                    self.boats.remove(&p.id);
                    self.rockets.insert(p.id);
                }
                // ClientPacketListener.handleUpdateAttributes: the movement speed has the modifiers
                // sent, the sprint's too, whatever the client's own sprint did since.
                C::UpdateAttributes(p) if p.id == self.client.entity_id => {
                    let speed = self
                        .client
                        .attributes
                        .key("minecraft:movement_speed")
                        .map(|k| k.attribute().registry_id());
                    if let Some(sent) = p.values.iter().find(|v| Some(v.attribute) == speed) {
                        let sprint = (sent.modifiers.iter()).any(|m| m.id == "minecraft:sprinting");
                        self.client.set_sprint_modifier(sprint).unwrap();
                    }
                }
                // The server ended the use (eaten, or stopped): entity event 9.
                C::EntityEvent(p) if p.id == self.client.entity_id && p.event == 9 => {
                    self.using = None;
                }
                C::AddEntity(p) if p.id != self.client.entity_id => {
                    let [x, y, z] = p.position;
                    let copy = Copy {
                        base: p.position,
                        at: Vec3::new(x, y, z),
                        steps: 0,
                    };
                    self.boats.insert(p.id, copy);
                }
                C::MoveEntityPos(play::MoveEntityPos(m))
                | C::MoveEntityPosRot(play::MoveEntityPosRot(m)) => {
                    if let (Some(copy), Some(delta)) = (self.boats.get_mut(&m.id), &m.delta) {
                        (copy.base, copy.steps) = (delta.end(copy.base), 3);
                    }
                }
                C::EntityPositionSync(p) => {
                    if let Some(copy) = self.boats.get_mut(&p.id) {
                        (copy.base, copy.steps) = (p.path.end(), 3);
                    }
                }
                C::RemoveEntities(p) => {
                    self.boats.retain(|id, _| !p.ids.contains(id));
                    self.rockets.retain(|id| !p.ids.contains(id));
                }
                C::BlockUpdate(p) => self.heard_block(p.pos, p.state),
                C::SectionBlocksUpdate(p) => {
                    for change in p.changes {
                        let local = |shift: i64| (change >> shift & 15) as i32;
                        let [x, y, z] = p.section.map(|s| s * 16);
                        let at = [x + local(8), y + local(0), z + local(4)];
                        self.heard_block(at, (change >> 12) as i32);
                    }
                }
                other => {
                    let name = format!("{other:?}");
                    let name = name.split(['(', ' ', '{']).next().unwrap_or("").to_owned();
                    *self.ignored.entry(name).or_default() += 1;
                }
            }
        }
    }

    /// One client tick with these keys and this look, as a client sends it.
    pub(super) fn client_tick(
        &mut self,
        game: &mut Game<'_>,
        input: u8,
        yaw: f32,
        pitch: f32,
        act: Option<Act>,
        lie: Option<Lie>,
    ) {
        self.handle(game);
        (self.client.yaw, self.client.pitch) = (yaw, pitch);
        self.click_delay = self.click_delay.saturating_sub(1);
        self.act(game, act);
        if let Some(Lie::Launch(at, v)) = lie
            && at as u64 == self.ticks
        {
            self.client.velocity = self.client.velocity.add_vector(Vec3::new(v[0], v[1], v[2]));
        }
        let slowed = self
            .use_of
            .filter(|_| self.using.is_some() && !matches!(lie, Some(Lie::NoSlow)))
            .map(Held::slowed);
        self.client.item_use_speed = slowed.map(|(speed, _)| speed);
        self.client.item_use_slows_sprint = slowed.is_some_and(|(_, slows)| slows);
        let before = self.client.position;
        if let Some(push) = self.push {
            self.client.nudge = push(&self.world, before);
        }
        let boats: Vec<_> = self
            .boats
            .values()
            .map(|copy| crate::game::boats::Boat::bounds_at(copy.at))
            .collect();
        MotionWorld {
            entities: &boats,
            player: &mut self.client,
            scene: &mut self.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
            loop_context: &game.loop_context,
            damage_hooks: &game.damage_hooks,
            tag_items: Some(game.res.items()),
            block_registries: Some(&game.pack.block_registries),
        }
        .controlled_simulation_tick(keys(input))
        .unwrap();
        // LocalPlayer.aiStep tells the server of a glide it starts, before the tick's move.
        if self.client.fall_flying && !self.told_glide {
            let id = self.client.entity_id;
            let action = 6;
            Self::send(
                game,
                S::PlayerCommand(play::PlayerCommand {
                    id,
                    action,
                    data: 0,
                }),
            );
        }
        self.told_glide = self.client.fall_flying;
        // LocalPlayer.tick sends the keys after aiStep, so after the glide's start.
        if input != self.told_input {
            self.told_input = input;
            Self::send(game, S::PlayerInput(play::PlayerInput { flags: input }));
        }
        self.glided += u32::from(self.client.fall_flying);
        self.boosted += u32::from(!self.rockets.is_empty());
        for copy in self.boats.values_mut().filter(|copy| copy.steps > 0) {
            let to = Vec3::new(copy.base[0], copy.base[1], copy.base[2]);
            let step = to.subtract(copy.at).scale(1.0 / f64::from(copy.steps));
            copy.steps -= 1;
            copy.at = if copy.steps == 0 {
                to
            } else {
                copy.at.add_vector(step)
            };
        }
        if let Some(ticks) = self.using.as_mut() {
            *ticks += 1;
        }
        // Entity.isInWaterOrRain, as the next click finds it.
        self.wet = self.client.fluids.was_touching_water;
        if let Some(Lie::AirJump(up)) = lie
            && input & JUMP != 0
            && !self.client.ground.on_ground
        {
            self.client.position.y = before.y + up;
            self.client.velocity.y = 0.0;
        }
        let mut claim = false;
        if let Some(Lie::GroundClaim(every)) = lie
            && self.ticks.is_multiple_of(every)
            && !self.client.ground.on_ground
        {
            self.client.position.y = before.y + 0.42;
            self.client.velocity.y = 0.333;
            claim = true;
        }
        if let Some(Lie::Stand(at)) = lie {
            (self.client.position, self.client.velocity) = (at, Vec3::ZERO);
            claim = true;
        }
        let c = &self.client;
        if c.sprinting != self.told_sprint {
            self.told_sprint = c.sprinting;
            Self::send(
                game,
                S::PlayerCommand(play::PlayerCommand {
                    id: c.entity_id,
                    action: if c.sprinting { 1 } else { 2 },
                    data: 0,
                }),
            );
        }
        // LocalPlayer.sendPosition.
        let (at, ground) = (c.position, c.ground.on_ground || claim);
        let flags = u8::from(ground);
        self.reminder += 1;
        let moved = at.distance(self.told_at) > 2.0e-4 || self.reminder >= 20;
        let turned = (yaw, pitch) != self.told_look;
        let packet = match (moved, turned) {
            (true, true) => Some(S::MovePlayerPosRot(play::MovePlayerPosRot {
                x: at.x,
                y: at.y,
                z: at.z,
                yaw,
                pitch,
                flags,
            })),
            (true, false) => Some(S::MovePlayerPos(play::MovePlayerPos {
                x: at.x,
                y: at.y,
                z: at.z,
                flags,
            })),
            (false, true) => Some(S::MovePlayerRot(play::MovePlayerRot { yaw, pitch, flags })),
            (false, false) if ground != self.told_ground => {
                Some(S::MovePlayerStatus(play::MovePlayerStatus { flags }))
            }
            _ => None,
        };
        if moved {
            (self.told_at, self.reminder) = (at, 0);
        }
        (self.told_look, self.told_ground) = ((yaw, pitch), ground);
        let quiet = packet.is_none();
        if let Some(packet) = packet {
            Self::send(game, packet);
        }
        if !(self.older && quiet) {
            Self::send(game, S::ClientTickEnd(Default::default()));
        }
        // FireworkRocketEntity.tick on the client, which runs after the player's: a glide is
        // boosted towards the look.
        let c = &mut self.client;
        if c.fall_flying {
            let look = horizon_world::view_direction::view_vector(pitch, yaw);
            for _ in &self.rockets {
                let m = c.velocity;
                c.velocity = Vec3::new(
                    m.x + look.x * 0.1 + (look.x * 1.5 - m.x) * 0.5,
                    m.y + look.y * 0.1 + (look.y * 1.5 - m.y) * 0.5,
                    m.z + look.z * 0.1 + (look.z * 1.5 - m.z) * 0.5,
                );
            }
        }
        self.ticks += 1;
    }

    /// What the client does with its keys in a tick, after the packets it handled.
    pub(super) fn act(&mut self, game: &mut Game<'_>, act: Option<Act>) {
        // Minecraft.handleKeybinds: with the key up a use is let go, and with it down one is
        // started again.
        let act = match act {
            Some(Act::Use(hand)) => {
                self.key = Some(hand);
                act
            }
            Some(Act::Release) => {
                self.key = None;
                act
            }
            None if self.using.is_some() && self.key.is_none() => Some(Act::Release),
            None if self.repeats && self.using.is_none() && self.click_delay == 0 => {
                self.key.map(Act::Use)
            }
            _ => act,
        };
        // The click, before the tick's move.
        match act {
            Some(Act::Use(hand)) if self.using.is_none() => {
                Self::send(
                    game,
                    S::UseItem(play::UseItem {
                        hand: i32::from(hand == Hand::Off),
                        sequence: self.ticks as i32 + 1,
                        yaw: self.client.yaw,
                        pitch: self.client.pitch,
                    }),
                );
                self.click_delay = 4;
                // TridentItem.use: a Riptide trident is not raised dry, nor one use from breaking.
                let held = if hand == Hand::Main {
                    self.holding()
                } else {
                    self.offhand
                };
                let starts = match held {
                    Some(Held::Riptide(_)) => self.wet || !self.rule.0,
                    Some(Held::Worn(_)) => !self.rule.0,
                    Some(Held::Food | Held::Spear | Held::HalfSpeed) => true,
                    Some(Held::Shield) => self.ticks >= self.cooling,
                    Some(Held::Rocket) | None => false,
                };
                if starts {
                    (self.using, self.use_of) = (Some(0), held);
                    self.use_off = hand == Hand::Off;
                }
            }
            Some(Act::Release) if self.using.is_some() => {
                Self::send(
                    game,
                    S::PlayerAction(play::PlayerAction {
                        action: 6,
                        pos: [0; 3],
                        direction: 0,
                        sequence: 0,
                    }),
                );
                let used = self.using.take().unwrap();
                if let Some(Held::Riptide(level) | Held::Worn(level)) = self.holding()
                    && used >= self.rule.1
                    && (self.wet || !self.rule.0)
                {
                    self.launch(game, level);
                }
            }
            Some(Act::Slot(slot)) => {
                Self::send(
                    game,
                    S::SetCarriedItem(play::SetCarriedItem {
                        slot: i16::from(slot),
                    }),
                );
                self.slot = usize::from(slot);
                if !self.use_off && self.hotbar[self.slot] != self.use_of {
                    self.using = None;
                }
            }
            Some(Act::Swap) => {
                Self::send(
                    game,
                    S::PlayerAction(play::PlayerAction {
                        action: 8,
                        pos: [0; 3],
                        direction: 0,
                        sequence: 0,
                    }),
                );
                if self.offhand.is_some() {
                    self.swapping = true;
                } else {
                    self.offhand = self.hotbar[self.slot].take();
                    self.using = None;
                }
            }
            Some(Act::Taken) => {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| {
                        let selected = g.selected;
                        g.inventory[selected] = None;
                    })
                    .unwrap();
                (self.hotbar[self.slot], self.using) = (None, None);
            }
            Some(Act::Stocked(slot)) => {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| {
                        g.inventory[usize::from(slot)] = g.inventory[g.selected].clone();
                    })
                    .unwrap();
                self.hotbar[usize::from(slot)] = self.hotbar[self.slot];
            }
            Some(Act::Put(slot, held)) => {
                let stack = Self::stack(game, held);
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| g.inventory[usize::from(slot)] = Some(stack))
                    .unwrap();
                self.hotbar[usize::from(slot)] = Some(held);
            }
            Some(Act::Elytra(on)) => {
                let elytra = on.then(|| ItemStack::new("minecraft:elytra", 1));
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| g.armor[1] = elytra)
                    .unwrap();
                self.client.glider = on;
            }
            Some(Act::Fill(from, to, name)) => {
                let state = game.pack.assets.registry.default_state(name).unwrap();
                // Sent to the players as the game sends its own changes.
                if game.world.block_log.is_none() {
                    game.world.block_log = Some(Vec::new());
                }
                for x in from[0]..=to[0] {
                    for y in from[1]..=to[1] {
                        for z in from[2]..=to[2] {
                            game.world.set(x, y, z, state).unwrap();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// TridentItem.releaseUsing on the client: the push along the look, the lift off the ground,
    /// the spin.
    pub(super) fn launch(&mut self, game: &mut Game<'_>, level: u8) {
        let strength = (1.5 + 0.75 * (f64::from(level) - 1.0)) * self.rule.2;
        let c = &mut self.client;
        let push = horizon_world::view_direction::riptide_push(c.pitch, c.yaw, strength as f32);
        c.velocity = c.velocity.add_vector(push);
        c.auto_spin_attack_ticks = 20;
        if c.ground.on_ground {
            MotionWorld {
                entities: &[],
                player: c,
                scene: &mut self.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                tag_items: None,
                block_registries: None,
            }
            .move_self(
                &mut horizon_world::move_gate::MoveGate::new(),
                Vec3::new(0.0, horizon_client::lan::prediction::launch::LIFT, 0.0),
            )
            .unwrap();
        }
        self.launches += 1;
    }

    /// `ShulkerBoxBlockEntity.tick` on the client: the box at `at` has its lid at `lid`, and pushed
    /// the player by `push` if it is in the way (after its move was sent, as block entities tick).
    pub(super) fn lid(
        &mut self,
        game: &Game<'_>,
        at: [i32; 3],
        lid: Shulker,
        push: Option<LidPush>,
    ) {
        self.world.shulkers.insert(at, lid);
        let Some((area, step)) = push else { return };
        let c = self.client.position;
        let body = Aabb::new(
            Vec3::new(c.x - 0.3, c.y, c.z - 0.3),
            Vec3::new(c.x + 0.3, c.y + 1.8, c.z + 0.3),
        );
        if body.intersects(area) {
            self.moved_by(game, MoverType::ShulkerBox, step);
        }
    }

    /// A block of the client's own moves the player by `step`.
    pub(super) fn moved_by(&mut self, game: &Game<'_>, mover: MoverType, step: Vec3) {
        // A piston's limit is by the tick.
        self.world.game_time = self.ticks as i64;
        let mut motion = MotionWorld {
            entities: &[],
            player: &mut self.client,
            scene: &mut self.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
            loop_context: &game.loop_context,
            damage_hooks: &game.damage_hooks,
            tag_items: None,
            block_registries: None,
        };
        match mover {
            MoverType::Piston => motion.piston_push(step),
            _ => motion.lid_push(mover, step),
        }
        .unwrap();
    }

    /// A block the server changed, in the client's copy from now.
    pub(super) fn heard_block(&mut self, [x, y, z]: [i32; 3], state: i32) {
        let state = horizon_world::registry::BlockStateId(state as u32);
        self.world.set(x, y, z, state).unwrap();
        if self.heard_blocks.last() != Some(&self.ticks) {
            self.heard_blocks.push(self.ticks);
        }
    }

    /// The block at a place in the client's copy.
    pub(super) fn block(&self, [x, y, z]: [i32; 3]) -> horizon_world::registry::BlockStateId {
        self.world.block(x, y, z)
    }

    /// The anticheat's log, once the run is over.
    pub(super) fn finish(self, game: &mut Game<'_>) -> Vec<String> {
        drop(game.lan.as_mut().unwrap().hub.anticheat.take());
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    pub(super) fn ignored(&self) -> String {
        format!("{:?}", self.ignored)
    }
}

/// The keys and the look of a player, tick after tick: a few ticks of one thing, then another.
struct Pilot {
    keys: u8,
    tap: u8,
    left: u32,
    yaw: f32,
    pitch: f32,
    turn: f32,
}

impl Pilot {
    fn next(&mut self, rng: &mut Rng, tick: usize, steep: bool) -> (u8, f32, f32) {
        if self.left == 0 {
            self.left = 1 + rng.below(30) as u32;
            self.tap = 0;
            self.keys = match rng.below(20) {
                0 => 0,
                1 => FORWARD,
                2 | 3 => FORWARD | SPRINT,
                // The jump held while it runs: a hop the tick it lands, up a step where one is.
                4..=8 => FORWARD | SPRINT | JUMP,
                9 => FORWARD | JUMP,
                10 => BACKWARD,
                11 => LEFT | JUMP,
                12 => SHIFT,
                13 => FORWARD | SHIFT,
                14 => JUMP,
                15 => {
                    self.tap = JUMP;
                    FORWARD | SPRINT | JUMP
                }
                16 => {
                    self.tap = FORWARD;
                    FORWARD
                }
                17 => FORWARD | RIGHT | SPRINT,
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
            self.pitch = if steep {
                rng.range(-80.0, 60.0) as f32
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

/// What a flight came to.
#[derive(Debug, Default)]
pub(super) struct Flown {
    pub(super) ticks: usize,
    pub(super) lines: Vec<String>,
    pub(super) prediction_ticks: Vec<u64>,
    pub(super) blatant_ticks: Vec<u64>,
    pub(super) teleports: u32,
    pub(super) launches: u32,
    pub(super) excused: u32,
    pub(super) played: u32,
    pub(super) server_uses: u32,
    pub(super) client_uses: u32,
    pub(super) spins: u32,
    pub(super) ignored: String,
    /// Server ticks a level rose on soon after an item was used or let go among client ticks
    /// the server heard together (the replay has the server's use as it is when it plays them,
    /// `lan::prediction`'s fuzz puts the same ticks down to it), and the others.
    pub(super) late_use: u32,
    pub(super) fresh: u32,
    /// The last lines of what the client did before the first of the others.
    pub(super) trail: Vec<String>,
}

/// Client ticks after a use heard in a burst in which a flag is put down to it: the burst's own,
/// and as many as the lib's fuzz gives the replay to meet the client again.
const AFTER: usize = 45;

/// An honest client flown by random keys for `ticks` client ticks in a scene of `terrain`: its
/// answers some ticks late, its ticks heard in bursts, an item used and let go, a Riptide
/// trident charged and let go wherever it is.
pub(super) fn fly_honest(seed: u64, terrain: Terrain, ticks: usize, held: Option<Held>) -> Flown {
    let mut flown = Flown::default();
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            let mut rng = Rng::new(seed);
            let mut scene = Rng::new(seed ^ 0x5CE7E);
            // On the shore, or over the pool with a trident to charge in it.
            let pool = terrain == Terrain::Water && matches!(held, Some(Held::Riptide(_)));
            let corner = if pool { 22.5 } else { 4.5 };
            let start = Vec3::new(
                corner + rng.below(3) as f64,
                f64::from(FLOOR) + 3.0,
                corner + rng.below(3) as f64,
            );
            let mut bench = Bench::new(game, &mut |put| blocks(terrain, &mut scene, put), start);
            if let Some(held) = held {
                bench.give(game, held, Hand::Main);
            }
            let steep = terrain == Terrain::Water;
            let mut pilot = Pilot {
                keys: 0,
                tap: 0,
                left: 0,
                yaw: rng.range(-180.0, 180.0) as f32,
                pitch: 0.0,
                turn: 0.0,
            };
            // Client ticks the server hears together, and client ticks still to hold the use key.
            let (mut unheard, mut hold) = (0u64, 0u32);
            let mut trail: VecDeque<String> = VecDeque::new();
            // Until this client tick a flag is put down to a use heard in a burst.
            let mut late_until = 0usize;
            let mut flags = 0usize;
            for i in 0..ticks {
                if rng.chance(0.05) {
                    let most = if rng.chance(0.2) { 12 } else { 4 };
                    bench.lag = rng.below(most);
                }
                if unheard == 0 && rng.chance(0.03) {
                    let most = if rng.chance(0.2) { 30 } else { 6 };
                    unheard = 1 + rng.below(most);
                }
                let (input, yaw, pitch) = pilot.next(&mut rng, i, steep);
                let act = if bench.using.is_some() {
                    hold = hold.saturating_sub(1);
                    (hold == 0).then_some(Act::Release)
                } else if held.is_some() && rng.chance(0.04) {
                    hold = 2 + rng.below(28) as u32;
                    flown.client_uses += 1;
                    Some(Act::Use(Hand::Main))
                } else {
                    None
                };
                // Not a Riptide trident's: its launch is told from the packets however they come.
                // `ANTICHEAT_FUZZ_STRICT`: nothing is put down to it, to look at those ticks.
                let strict = std::env::var_os("ANTICHEAT_FUZZ_STRICT").is_some();
                if act.is_some()
                    && unheard > 0
                    && !strict
                    && !matches!(held, Some(Held::Riptide(_)))
                {
                    late_until = late_until.max(i + unheard as usize + AFTER);
                }
                bench.client_tick(game, input, yaw, pitch, act, None);
                let c = &bench.client;
                if trail.len() == 40 {
                    trail.pop_front();
                }
                trail.push_back(format!(
                    "tick {i}: keys {input:#04x} {act:?} at {:.3} {:.3} {:.3} ground {} sprinting {} using {:?} lag {} unheard {unheard}",
                    c.position.x, c.position.y, c.position.z, c.ground.on_ground, c.sprinting, bench.using, bench.lag
                ));
                if unheard > 0 {
                    unheard -= 1;
                    if unheard > 0 {
                        continue;
                    }
                }
                bench.server_tick(game);
                // A stall on the client's side: the server ticks on its own.
                if rng.chance(0.01) {
                    for _ in 0..1 + rng.below(4) {
                        bench.server_tick(game);
                    }
                }
                let now = bench.prediction_ticks.len() + bench.blatant_ticks.len();
                let new = (now - std::mem::replace(&mut flags, now)) as u32;
                if i < late_until {
                    flown.late_use += new;
                } else {
                    flown.fresh += new;
                    if new > 0 && flown.trail.is_empty() {
                        flown.trail = trail.iter().cloned().collect();
                    }
                }
            }
            flown.ticks = ticks;
            flown.prediction_ticks = bench.prediction_ticks.clone();
            flown.blatant_ticks = bench.blatant_ticks.clone();
            (flown.teleports, flown.launches) = (bench.teleports, bench.launches);
            (flown.excused, flown.played) = (bench.excused, bench.played);
            (flown.server_uses, flown.spins) = (bench.server_uses, bench.spins);
            flown.ignored = bench.ignored();
            flown.lines = bench.finish(game);
        });
    });
    flown
}

/// The harness itself: a client that walks, jumps and stands is played again exactly through
/// the packets, with no excuse, and one that jumps in the air is counted. Without this the fuzz
/// below could pass with everything excused.
#[test]
#[ignore = "daily"]
fn the_packet_bench_plays_a_walk_and_counts_an_air_jump() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    for lie in [None, Some(Lie::AirJump(0.42))] {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_game(|game| {
                let mut scene = Rng::new(7);
                let start = Vec3::new(8.5, f64::from(FLOOR), 8.5);
                let mut bench = Bench::new(
                    game,
                    &mut |put| blocks(Terrain::Flat, &mut scene, put),
                    start,
                );
                for i in 0..200usize {
                    let input = match i / 40 {
                        0 => FORWARD,
                        1 => FORWARD | SPRINT | JUMP,
                        2 => 0,
                        3 => FORWARD | LEFT | JUMP,
                        _ => BACKWARD,
                    };
                    bench.client_tick(game, input, 30.0, 0.0, None, lie);
                    bench.server_tick(game);
                }
                let (excused, played) = (bench.excused, bench.played);
                let (prediction, blatant) =
                    (bench.prediction_ticks.len(), bench.blatant_ticks.len());
                let ignored = bench.ignored();
                let moved = bench.client.position.distance(start);
                let lines = bench.finish(game);
                println!(
                    "lie {lie:?}: {played} server ticks with a replay, {excused} excused, {prediction} prediction and {blatant} blatant flags, {} log lines, moved {moved:.1}, ignored {ignored}",
                    lines.len()
                );
                assert!(
                    played >= 190 && moved > 3.0,
                    "the replay ran and the client moved"
                );
                if lie.is_none() {
                    assert_eq!(excused, 0, "an honest walk is excused nowhere");
                    assert!(lines.is_empty(), "{}", lines.join("\n"));
                } else {
                    assert!(prediction >= 20, "air jumps are counted: {prediction}");
                }
            });
        });
    }
}

/// Honest clients through every terrain, with food and with a Riptide trident: no line in the
/// anticheat's log.
#[test]
#[ignore = "daily"]
fn an_honest_client_heard_in_packets_is_never_flagged() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let ticks = steps(400);
    let shown: usize = std::env::var("ANTICHEAT_FUZZ_SHOW").map_or(1, |n| n.parse().unwrap());
    let mut failed = Vec::new();
    let (mut flights, mut all, mut excused, mut played) = (0, 0, 0, 0);
    let (mut uses, mut server_uses, mut launches, mut spins, mut teleports) = (0, 0, 0, 0, 0);
    let mut lines = 0;
    // Flights with flags put down to a use heard in a burst, and those flagged server ticks.
    let mut late = (0u32, 0u32);
    for seed in seeds(2) {
        for (t, terrain) in TERRAINS.into_iter().enumerate() {
            for (h, held) in [None, Some(Held::Food), Some(Held::Riptide(3))]
                .into_iter()
                .enumerate()
            {
                let flown = fly_honest(seed * 1000 + (t * 10 + h) as u64, terrain, ticks, held);
                flights += 1;
                all += flown.ticks;
                excused += flown.excused;
                played += flown.played;
                uses += flown.client_uses;
                server_uses += flown.server_uses;
                launches += flown.launches;
                spins += flown.spins;
                teleports += flown.teleports;
                lines += flown.lines.len();
                late.0 += u32::from(flown.late_use > 0);
                late.1 += flown.late_use;
                if flown.fresh > 0 {
                    failed.push(format!(
                        "seed {seed}, {terrain:?}, {held:?}: {} flagged server ticks ({} more put down to a use in a burst), {} lines (prediction at server ticks {:?}, blatant at {:?}); ignored {}\n{}\n{}",
                        flown.fresh,
                        flown.late_use,
                        flown.lines.len(),
                        &flown.prediction_ticks[..flown.prediction_ticks.len().min(8)],
                        &flown.blatant_ticks[..flown.blatant_ticks.len().min(8)],
                        flown.ignored,
                        flown.lines[..flown.lines.len().min(12)].join("\n"),
                        flown.trail.join("\n"),
                    ));
                }
            }
        }
    }
    println!(
        "honest, in packets: {flights} flights, {all} client ticks; {played} server ticks with a replay, {excused} of them excused; {uses} item uses by the client, {server_uses} server ticks with an item in use; {launches} Riptide launches, {spins} server ticks in a spin; {teleports} teleports; {lines} log lines; in {} flights, {} flagged server ticks put down to an item's use heard in a burst; {} flights flagged otherwise",
        late.0,
        late.1,
        failed.len()
    );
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

/// A flight of `ticks` client ticks in a scene `build` gives, from `start`: `script` says what
/// each tick does (keys, yaw, pitch, a click, a lie, and whether the server ticks after it).
pub(super) struct Run {
    pub(super) lines: Vec<String>,
    pub(super) prediction: usize,
    pub(super) blatant: usize,
    pub(super) launches: u32,
    pub(super) server_uses: u32,
    pub(super) spins: u32,
    /// How far up each client tick went.
    pub(super) rose: Vec<f64>,
    /// The teleports the server sent after the client joined.
    pub(super) teleports: u32,
    /// The client ticks block changes reached the client on.
    pub(super) heard_blocks: Vec<u64>,
}

pub(super) type Step = (u8, f32, f32, Option<Act>, Option<Lie>, bool);

pub(super) fn run(
    build: &mut dyn FnMut(&mut dyn FnMut(i32, i32, i32, &str)),
    start: Vec3,
    held: Option<Held>,
    rule: LaunchRule,
    ticks: usize,
    script: &mut dyn FnMut(usize, &Bench) -> Step,
) -> Run {
    run_on(build, start, held, rule, ticks, LIVE, script)
}

/// [`run`] on a server that runs as `server` says.
pub(super) fn run_on(
    build: &mut dyn FnMut(&mut dyn FnMut(i32, i32, i32, &str)),
    start: Vec3,
    held: Option<Held>,
    rule: LaunchRule,
    ticks: usize,
    server: Server,
    script: &mut dyn FnMut(usize, &Bench) -> Step,
) -> Run {
    let mut out = None;
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            let mut bench = Bench::new(game, build, start);
            if let Some(held) = held {
                bench.give(game, held, Hand::Main);
            }
            (bench.rule, bench.lag) = (rule, server.lag);
            if server.older {
                bench.older = true;
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(CONN, |g| {
                    g.sender.older_client = Some(ServerVersion::V1_21_1);
                });
            }
            if !server.prediction {
                bench.configure(game, |c| c.prediction.enabled = false);
            }
            bench.teleports = 0;
            let mut rose = Vec::new();
            for i in 0..ticks {
                let (input, yaw, pitch, act, lie, heard) = script(i, &bench);
                let before = bench.client.position.y;
                bench.client_tick(game, input, yaw, pitch, act, lie);
                rose.push(bench.client.position.y - before);
                if heard {
                    bench.server_tick(game);
                }
            }
            bench.server_tick(game);
            let (prediction, blatant) = (bench.prediction_ticks.len(), bench.blatant_ticks.len());
            let (launches, server_uses, spins) = (bench.launches, bench.server_uses, bench.spins);
            let (teleports, heard_blocks) = (bench.teleports, bench.heard_blocks.clone());
            out = Some(Run {
                lines: bench.finish(game),
                prediction,
                blatant,
                launches,
                server_uses,
                spins,
                rose,
                teleports,
                heard_blocks,
            });
        });
    });
    out.expect("the game ran")
}

/// A pool three deep over the whole scene, or water one block deep on the floor.
pub(super) fn pool(deep: bool) -> impl FnMut(&mut dyn FnMut(i32, i32, i32, &str)) {
    move |put| {
        let mut none = Rng::new(1);
        blocks(Terrain::Ice, &mut none, put);
        for x in 1..EDGE {
            for z in 1..EDGE {
                put(x, FLOOR - 1, z, "minecraft:stone");
                if deep {
                    for y in FLOOR - 3..FLOOR {
                        put(x, y, z, "minecraft:water");
                    }
                } else {
                    put(x, FLOOR, z, "minecraft:water");
                }
            }
        }
    }
}

/// A Riptide launch as the client makes it, from the use at tick `at` on: the key held `held`
/// ticks looking up, then let go. `together`: the ticks from this one to the use's are heard by
/// the server at once.
pub(super) fn charge(
    at: usize,
    held: usize,
    together: std::ops::Range<usize>,
) -> impl FnMut(usize, &Bench) -> Step {
    move |i, _| {
        let act = if i == at {
            Some(Act::Use(Hand::Main))
        } else {
            (i == at + held).then_some(Act::Release)
        };
        (0, 20.0, -80.0, act, None, !together.contains(&i))
    }
}

/// A Riptide launch as the server's own copy makes it too is not flagged, and a launch nothing
/// was charged for is.
#[test]
#[ignore = "daily"]
fn a_riptide_launch_passes_and_one_never_charged_is_counted() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let inside = Vec3::new(24.5, f64::from(FLOOR) - 2.0, 24.5);
    let riptide = Some(Held::Riptide(3));
    let plain = run(
        &mut pool(true),
        inside,
        riptide,
        (true, 10, 1.0),
        34,
        &mut charge(10, 12, 0..0),
    );
    let top = plain.rose.iter().copied().fold(0.0, f64::max);
    println!(
        "launched: {} server ticks with the trident raised, {} in a spin, {} prediction and {} blatant flags, highest tick {top:.3}",
        plain.server_uses, plain.spins, plain.prediction, plain.blatant
    );
    assert_eq!(plain.launches, 1);
    assert!(plain.spins > 0, "the server's copy spins");
    assert!((2.8..3.2).contains(&top), "{top}");
    assert!(plain.lines.is_empty(), "{}", plain.lines.join("\n"));
    let never = run(
        &mut pool(true),
        inside,
        riptide,
        (true, 10, 1.0),
        50,
        &mut |_, _| {
            (
                0,
                20.0,
                -80.0,
                None,
                Some(Lie::Launch(22, [0.0, 3.0, 0.0])),
                true,
            )
        },
    );
    println!(
        "never charged: {} prediction and {} blatant flags",
        never.prediction, never.blatant
    );
    assert!(never.blatant >= 1, "{}", never.lines.join("\n"));
    assert!(
        never
            .lines
            .iter()
            .any(|l| l.contains("air flight exceeded replay")),
        "{}",
        never.lines.join("\n")
    );
}
/// The log names the item the server has in use: a client that eats without the slowdown is
/// flagged with the bread, one that jumps in the air with none.
#[test]
#[ignore = "daily"]
fn the_log_names_the_item_in_use() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let at = Vec3::new(8.5, f64::from(FLOOR), 8.5);
    let mut flat = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
        let mut none = Rng::new(1);
        blocks(Terrain::Ice, &mut none, put);
    };
    let noslow = run(
        &mut flat,
        at,
        Some(Held::Food),
        (true, 10, 1.0),
        60,
        &mut |i, _| {
            let act = (i == 10).then_some(Act::Use(Hand::Main));
            (FORWARD, 0.0, 0.0, act, Some(Lie::NoSlow), true)
        },
    );
    println!(
        "no slowdown: {} lines\n{}",
        noslow.lines.len(),
        noslow.lines[..noslow.lines.len().min(3)].join("\n")
    );
    assert!(
        noslow
            .lines
            .iter()
            .filter(|l| l.contains(", using minecraft:bread "))
            .count()
            >= 5,
        "{}",
        noslow.lines.join("\n")
    );
    assert!(
        noslow.lines.iter().any(|l| l.contains(
            ", using minecraft:bread 6 (last use heard 5 ticks ago, last release never heard)"
        )),
        "{}",
        noslow.lines.join("\n")
    );
    let jump = run(&mut flat, at, None, (true, 10, 1.0), 60, &mut |_, _| {
        (
            FORWARD | JUMP,
            0.0,
            0.0,
            None,
            Some(Lie::AirJump(0.42)),
            true,
        )
    });
    assert!(
        !jump.lines.is_empty() && jump.lines.iter().all(|l| l.contains(", using none)")),
        "{}",
        jump.lines.join("\n")
    );
}

/// A stack's own `use_effects` slow its player instead of its item's: a client that sprints on
/// at half its speed while it eats is not flagged, one that keeps all of it is.
#[test]
#[ignore = "daily"]
fn a_stacks_own_use_effects_slow_the_replay() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let at = Vec3::new(8.5, f64::from(FLOOR), 8.5);
    let mut flat = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
        let mut none = Rng::new(1);
        blocks(Terrain::Ice, &mut none, put);
    };
    let mut eats = |lie: Option<Lie>| {
        run(
            &mut flat,
            at,
            Some(Held::HalfSpeed),
            (true, 10, 1.0),
            40,
            &mut |i, _| {
                let act = (i == 10).then_some(Act::Use(Hand::Main));
                (FORWARD | SPRINT, 0.0, 0.0, act, lie, true)
            },
        )
    };
    let honest = eats(None);
    assert!(honest.server_uses >= 20, "{}", honest.server_uses);
    assert!(honest.lines.is_empty(), "{}", honest.lines.join("\n"));
    assert!(!eats(Some(Lie::NoSlow)).lines.is_empty());
}

/// A client that jumps in the air and says it stands on the ground: the `ground` check judges
/// each claim as before (the replay takes no ground from the client's word), and the jumps count.
#[test]
#[ignore = "daily"]
fn a_false_ground_claim_is_still_the_ground_checks() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    let at = Vec3::new(8.5, f64::from(FLOOR), 8.5);
    let mut flat = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
        let mut none = Rng::new(1);
        blocks(Terrain::Ice, &mut none, put);
    };
    let claims = run(&mut flat, at, None, (true, 10, 1.0), 200, &mut |_, _| {
        (
            FORWARD | JUMP,
            0.0,
            0.0,
            None,
            Some(Lie::GroundClaim(15)),
            true,
        )
    });
    let ground = claims
        .lines
        .iter()
        .filter(|l| l.contains(" failed ground "))
        .count();
    let prediction = claims
        .lines
        .iter()
        .filter(|l| l.contains(" failed prediction "))
        .count();
    println!(
        "false ground claims: {ground} ground lines, {prediction} prediction lines, {} blatant flags",
        claims.blatant
    );
    assert!(ground >= 5, "{}", claims.lines.join("\n"));
    assert!(prediction >= 5, "{}", claims.lines.join("\n"));
}

/// A carrot clicked on stone can't be planted and is eaten: the server ties the meal to the tick of
/// the block packet, with either hand. A click that starts none leaves its tick alone.
#[test]
fn a_meal_started_on_a_block_marks_the_tick_of_its_packet() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    for (item, off_hand) in [("carrot", false), ("carrot", true), ("stick", false)] {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_game(|game| {
                let at = Vec3::new(8.5, f64::from(FLOOR), 8.5);
                let mut floor = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
                    blocks(Terrain::Ice, &mut Rng::new(1), put);
                };
                let mut bench = Bench::new(game, &mut floor, at);
                let stack = ItemStack::new(&format!("minecraft:{item}"), 8);
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(CONN, |g| {
                    if off_hand {
                        g.offhand = Some(stack);
                    } else {
                        g.inventory[g.selected] = Some(stack);
                    }
                    g.food = 10;
                })
                .unwrap();
                Bench::send(
                    game,
                    S::UseItemOn(play::UseItemOn {
                        hand: i32::from(off_hand),
                        pos: [8, FLOOR - 1, 9],
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence: 9000,
                    }),
                );
                bench.client_tick(game, 0, 0.0, 0.0, None, None);
                bench.server_tick(game);
                let g = game.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
                let record = g.record.as_deref().unwrap();
                let used: Vec<_> = record.ticks().filter(|t| t.used == Some(true)).collect();
                if item == "carrot" {
                    assert_eq!(used.len(), 1, "off hand {off_hand}");
                    assert_eq!(used[0].slowed, Some((0.2, true)));
                    assert_eq!(g.heard_use, Some(off_hand));
                } else {
                    assert!(used.is_empty() && g.heard_use.is_none());
                }
                assert_eq!(record.awaiting_judgement(), 0);
                // A dead player's click is dropped before anything judges it.
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| {
                        g.record.as_mut().unwrap().block_used(9001);
                        g.dead = true;
                    })
                    .unwrap();
                game.lan_guest_packet(
                    CONN,
                    S::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: [8, FLOOR - 1, 9],
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence: 9001,
                    }),
                );
                let g = game.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
                assert_eq!(g.record.as_ref().unwrap().awaiting_judgement(), 0);
                bench.finish(game);
            });
        });
    }
}
