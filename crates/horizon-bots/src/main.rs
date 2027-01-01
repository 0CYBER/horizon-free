//! `horizon-bots`: load-test bots for any Minecraft Java Edition 26.4.1 server, vanilla, Paper or Horizon
//! (docs/server.md, section 9). Each bot logs in offline, goes through configuration as vanilla's client
//! does, answers keep-alives and pings, accepts teleports, acknowledges chunk batches, and moves at 20 Hz.
//!
//! Bots fly a little above the ground, so the server must give them creative mode (`gamemode=creative`
//! and `force-gamemode=true`): they need no world of their own, and no server can refuse their moves for
//! walking into terrain. Every behaviour is deterministic from `--seed`.
//!
//! `--behaviour build` changes the world, for a block log's and chat moderation's load (src/build.rs): the bots
//! place and break blocks in the air, use a chest, chat and send `/msg`. The report counts the block changes the
//! server told each bot of (`block_changes`), the chests opened, and the chat lines and `/msg` sent.
//!
//! `--behaviour fight` is the exception: the bots play in survival (`gamemode=survival`, `force-gamemode=true`,
//! and `allow-flight=true` because they hold their spawn height instead of standing on terrain they cannot
//! see). They track the entities the server sends, walk to the nearest living one and attack it at vanilla's
//! bare-hand cooldown (every 5 ticks). With `--pvp true` (the default) the other bots are targets too, which
//! hurts only when the server has `pvp=true`.
//!
//!   horizon-bots --server 127.0.0.1:25565 --bots 25 --behaviour mixed --seconds 360 --report bots.json
//!
//! It prints one JSON line a second (bots online, chunks received), one with the first bot's spawn position, and
//! writes a summary with `--report`.
//! A bot moves only while it holds the chunk it stands in: vanilla's client stops ticking its player in a chunk
//! it hasn't received, so a player can't outrun the server's chunk sending, on any server.
//! Each bot also keeps the chunks it holds, as a client's chunk cache does, so the report tells chunks that
//! entered the view apart from chunks sent again while the bot still held them (`resent`), and counts the
//! times the server pulled a bot back (`pulled_back`: a teleport after the first, as for "moved too quickly").
//! A teleport that lands more than 64 blocks from both the bot and the spot its walk centres on isn't a pull-back:
//! the server moved the bot (a /tp, as `tools/server_bench.py --spread` sends), and it walks around where it
//! landed from then on.
//! `pulls` (src/pulls.rs) tells the pull-backs apart: `early` (within 10 s of the join or a respawn), `repeat` (the same wall
//! again within 2 s: a bot can't see blocks) and `isolated` (the ones to look into), `jump` (the server had the bot more than
//! 2 blocks from where its last move said it was) and `deaths_early` (within 30 s of the join or a respawn).

//! The report also has wire bytes in and out (`bytes_in`, `bytes_out`, per bot and in total, after
//! compression) and join-time percentiles (`join_time`: p50, p99 and max in milliseconds).
#![recursion_limit = "256"]

use horizon_protocol::{
    PROTOCOL_VERSION,
    buf::{Reader, Writer},
    chunk_batch::ChunkBatchSizeCalculator,
    connection::{ConnWriter, Connection, Counters},
    crypto::{OPTION_COMPRESSION, offline_uuid},
    entity_data, ids,
    item::Stack,
    packets::{
        Empty, configuration,
        handshake::{self, Intention},
        login::{self, ServerHello},
        play, recipes,
    },
};
use serde_json::json;
mod build;
mod chunks;
mod far;
mod pulls;
mod survive;
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const HELP: &str = "\
horizon-bots: load-test bots for a Minecraft Java Edition 26.4.1 server (offline mode, creative)

  --server HOST:PORT     default 127.0.0.1:25565; an IPv6 host in brackets, [::1]:25565
  --bots N               default 10
  --behaviour B          idle, hotbar, walk, explore, fight, build or mixed (60 % walk, 20 % explore, 20 % idle);
                         default mixed.
                         build: each at its own spot over the spawn, places and breaks blocks, moves a stack
                         into or out of a chest, chats and sends /msg to another bot (--build-rate...).
                         fight needs gamemode=survival, force-gamemode=true and allow-flight=true.
                         stand: stays on the ground where the server puts it (/tp), for a survival test.
                         roam: as stand, but walks to random points 8 to 48 blocks from where the server put it
                         (survival, allow-flight=true; the report counts the moves the server refused).
                         Every bot answers a death (SetHealth 0) with a respawn request, whatever it does.
                         survive: walk, build, craft and move items in provisioned survival plots.
  --survive-at X,Y,Z     feet of plot 0. Plots are spaced 8 blocks apart in rows of five.
                         Teleport bots to their plot, place a floor below and a chest at X+1,Y,Z.
                         Hotbar slots 0..7: dirt, logs, sticks, shulker, cargo, pickaxe, food, drops.
                         One abusive client, to test a server's limits (run it beside a normal crowd):
                         flood-move (--flood moves a tick, each 64 to 256 blocks away, ignoring chunks),
                         flood-acks (--flood chunk batch acks asking for 64 chunks a tick, while exploring),
                         flood-packets (--flood rotations a tick),
                         flood-chunks (one move a tick, 9.9 blocks straight ahead: as fast as the
                         moved-too-quickly check allows, never waiting for chunks),
                         and --flood a tick of packets that cost the server work:
                         flood-use (place and break stone around itself), flood-click (inventory
                         clicks with a stale state), flood-suggest (command suggestions, every
                         other one 30 000 characters long), flood-book (100 pages of 1024 characters
                         into a writable book), flood-sign (four 384-character lines on the block
                         below), flood-recipe (recipe book placements)
  --ack-mode MODE        chunk batch feedback: vanilla (default) or 64 (fixed chunks per tick);
                         one ACK per completed batch; use explore for a controlled pacing test
  --flood N              packets a tick for the flood behaviours; default 100
  --say-every N          each bot says a line in chat every N ticks (its own phase), whatever it does;
                         default 0, never
  --attack NAME          attack the player NAME twice a second, from wherever the bot is (a reach test),
                         swinging after each attack as vanilla's client does. NAME,NAME...: each of them
                         in the same tick (a multi-target kill aura, for the anticheat's tests);
                         the report gives each bot's last health. A UUID instead of a NAME: the
                         entity with that UUID (a boat summoned with it, say)
  --attack-after S       start attacking S seconds after joining; default 5
  --attack-rounds N      stop after N rounds of attacks (each hits every target seen so far once);
                         default no limit
  --no-swing             attack without swinging (a kill aura hiding its swing, for the anticheat's tests)
  --clicks N             swing at the air N times a second, as steadily as whole client ticks allow
                         (an autoclicker, for the anticheat's tests); default 0, never
  --click-jitter F       spread the time between two of those clicks by F of it, as a hand does
                         (0.15: 15 %); default 0
  --reconnect            join again when the connection is lost (a server restart), until the run ends; prints a
                         JSON line when a bot is back in play (\"ready\": it holds every chunk round it) and when it
                         stops being so (\"lost\"), each with the wall-clock time (unix_ms)
  --stdin-stop           end the run, with its report, when a line `stop` arrives on standard input (a bench that
                         starts its measure window once the bots hold their chunks)
  --no-respawn           stay dead: no respawn request at SetHealth 0 (a player left on the death screen)
  --run TICK:COMMAND     a command (no slash) each bot types TICK ticks after joining, as a player does; repeat
                         the flag for more (the command runs as that player, not on the console)
  --no-loaded            never say the level is loaded (ServerboundPlayerLoadedPacket): a vanilla server
                         ignores the player's moves and actions for its first 3 seconds
  --no-read              stop reading from the server once spawned (a client that lets the
                         server's replies pile up)
  --join-every SECONDS   default 1
  --seconds N            how long to run after the first bot joins; default 60
  --view-distance N      what the bots ask for, 2 to 127; default 10
  --seed N               default 12345
  --explore-speed B      blocks a second an explore bot flies; default 22 (as fast as chunks come)
  --explore-distance B   stop exploring after B blocks, then hold position; default unlimited
  --build-rate N         build bots: blocks placed or broken a second, 20 at most; default 2
  --chest-every S        build bots: seconds between chest visits; default 20
  --chat-every S         build bots: seconds between chat lines; default 10
  --msg-every S          build bots: seconds between /msg; default 30 (each of these four: 0 for none)
  --pvp B                fight bots also attack each other (true or false); default true
  --crits                fight bots swing at a sword's full strength (every 13 ticks) and jump into every
                         other swing, landing it while falling: a critical hit, then a sweep from the
                         ground (give them swords); for PvP benches (crit and sweep particles)
  --name PREFIX          bot names: PREFIX0, PREFIX1...; default Bot
  --first-index N        number the bots from N (PREFIXN, PREFIXN+1...); default 0: a second run of bots
                         beside the first, with names of their own
  --chunk-cache DIR      with --brand horizon, keep the chunks a Horizon server sends in DIR, one folder
                         per bot, and take its references for them on a later run
  --brand B              the client brand sent in configuration (minecraft:brand); default none. horizon
                         also paces chunk batches as the game does, not by their download time as vanilla
  --far D                ask the server for far terrain out to D chunks, 1024 at most (horizon:lod, needs
                         --brand horizon and a server with horizon-lod-distance), as a Horizon client with
                         LOD Distance D does: one pass of its plan, nearest first; the report gives each
                         bot's tiles, bytes and seconds (src/far.rs), and each second's line how many bots
                         finished their pass (far_done)
  --far-inflight N       requests waiting at once at most; default the server's offer, which is also the most (1: each
                         tile's round trip alone)
  --far-after S          start asking S seconds after joining (after a /tp to spread the bots); default 3
  --far-exit             stop (and write the report) once every bot has finished its far pass, instead of at --seconds
  --far-follow           keep asking for the plan around where the bot is now, as a client does while its player moves
                         (a flight, a /tp): after its first pass it plans again each chunk it moves, and the report
                         says how long the tiles near it waited and how many it was sent that it no longer wanted
  --far-dump DIR         keep every tile each bot got in DIR/<name>.tiles, to compare servers byte for byte
  --height H             blocks above spawn the bots fly at (walk, explore, idle); default 24
  --ground               claim the ground in every move (with --height 0 on a flat world: walking
                         on it; higher, or over water: a no-fall or jesus cheat, to test an anticheat)
  --give SLOT:ID:COUNT,...  creative-slot packets sent once joined (inventory menu slot, item
                         registry id, count), to test what a server takes
  --click X,Y,Z:SLOT:BUTTON:MODE  3 s after joining, open the block at X,Y,Z (a chest), then a second later
                         click SLOT of its window (ServerboundContainerClickPacket), to test what a server takes
  --raw TICK:ID:HEX,...  raw serverbound play packets (id, body in hex) sent TICK ticks after joining,
                         to test what a server takes
  --timer F              cheat, to test an anticheat: tick F times as fast as vanilla's client (1.5: 30 Hz)
  --report FILE          a JSON summary at the end (- prints it after the per-second lines)
  --capture FILE         record the first bot's play packets (milliseconds since it joined, id, body)
                         for crates/horizon-protocol/examples/net_replay.rs
  --sealed-capture FILE  first bot, synthetic loopback fixtures only: wire v1 JSONL for net_capture.py diff --sealed
";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Behaviour {
    Idle,
    Stand,
    /// Survival on foot: walks to random points near where the server put it, on the ground flag, holding its
    /// height (so the server needs `allow-flight=true`, as for `fight`). Follows a respawn or a teleport.
    Roam,
    Hotbar,
    Walk,
    Explore,
    /// Flies to its own cell of a grid 320 blocks apart round the spawn, then stands still: players far enough
    /// apart to be regions of their own.
    Scatter,
    Fight,
    Build,
    Survive,
    FloodMove,
    FloodAcks,
    FloodPackets,
    FloodChunks,
    FloodUse,
    FloodClick,
    FloodSuggest,
    FloodBook,
    FloodSign,
    FloodRecipe,
}

impl Behaviour {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Stand => "stand",
            Self::Roam => "roam",
            Self::Hotbar => "hotbar",
            Self::Walk => "walk",
            Self::Explore => "explore",
            Self::Scatter => "scatter",
            Self::Fight => "fight",
            Self::Build => "build",
            Self::Survive => "survive",
            Self::FloodMove => "flood-move",
            Self::FloodAcks => "flood-acks",
            Self::FloodPackets => "flood-packets",
            Self::FloodChunks => "flood-chunks",
            Self::FloodUse => "flood-use",
            Self::FloodClick => "flood-click",
            Self::FloodSuggest => "flood-suggest",
            Self::FloodBook => "flood-book",
            Self::FloodSign => "flood-sign",
            Self::FloodRecipe => "flood-recipe",
        }
    }
}

struct Options {
    host: String,
    port: u16,
    bots: usize,
    behaviour: String,
    survive_at: Option<[i32; 3]>,
    join_every: f64,
    seconds: u64,
    view_distance: i8,
    seed: u64,
    explore_speed: f64,
    explore_distance: f64,
    pvp: bool,
    /// --build-rate, --chest-every, --chat-every, --msg-every.
    build: build::Rates,
    /// The players or entity UUIDs to attack, how long after joining to start,
    /// and how many rounds.
    attack: Option<String>,
    attack_after: f64,
    attack_rounds: u32,
    no_swing: bool,
    /// --clicks and --click-jitter.
    clicks: f64,
    click_jitter: f64,
    /// --crits: fight bots alternate jumped critical hits and sweeps at a sword's cooldown.
    crits: bool,
    flood: usize,
    /// --say-every: ticks between a bot's chat lines; 0 never.
    chat_every: u64,
    /// None uses vanilla estimation; --ack-mode 64 requests a fixed rate.
    ack_rate: Option<f32>,
    no_read: bool,
    no_loaded: bool,
    /// --no-respawn: a dead bot stays on the death screen.
    no_respawn: bool,
    /// --stdin-stop: a line `stop` on standard input ends the run.
    stdin_stop: bool,
    /// --reconnect: join again after the connection is lost, and say when each bot is in play.
    reconnect: bool,
    /// --run: (tick after joining, command) every bot types.
    run: Vec<(u64, String)>,
    height: f64,
    ground: bool,
    /// --raw: (tick after joining, packet id, body).
    raw: Vec<(u64, i32, Vec<u8>)>,
    /// ServerboundSetCreativeModeSlotPackets to send once joined: (slot, item id, count).
    give: Vec<(i16, i32, i32)>,
    /// --click: the block to open, then the slot, button and click type in its window.
    click: Option<([i32; 3], i16, i8, i32)>,
    name: String,
    /// --first-index: the number of the first bot's name.
    first_index: usize,
    /// The `minecraft:brand` to send, if any.
    brand: Option<String>,
    /// --chunk-cache: where each bot keeps its chunks.
    chunk_cache: Option<PathBuf>,
    report: Option<String>,
    /// --capture: where the first bot's play packets go.
    capture: Option<String>,
    sealed_capture: Option<PathBuf>,
    /// How many times as fast as vanilla's 20 Hz the bots tick (a timer cheat above 1).
    timer: f64,
    /// --far: far terrain out to this many chunks (0: none), from this long after joining.
    far: u32,
    far_after: f64,
    far_inflight: usize,
    far_exit: bool,
    far_follow: bool,
    far_dump: Option<String>,
}

/// `--server`'s host and port: `HOST`, `HOST:PORT`, `[IPV6]:PORT` or an IPv6 address alone. `::1:25565`
/// is no IPv6 address, so its last part is a port; `::1:2555` is one, so a port needs `[::1]:2555`.
fn server_address(text: &str) -> Option<(String, u16)> {
    if !text.starts_with('[')
        && text.parse::<std::net::Ipv6Addr>().is_err()
        && let Some((host, port)) = text.rsplit_once(':')
    {
        return Some((host.to_owned(), port.parse().ok()?));
    }
    horizon_protocol::server_status::split_address(text)
}

/// The address as `--server` takes it.
fn address_text(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut o = Options {
        host: "127.0.0.1".into(),
        port: 25565,
        bots: 10,
        behaviour: "mixed".into(),
        survive_at: None,
        join_every: 1.0,
        seconds: 60,
        view_distance: 10,
        seed: 12345,
        explore_speed: 22.0,
        explore_distance: f64::INFINITY,
        pvp: true,
        build: build::Rates::default(),
        attack: None,
        attack_after: 5.0,
        attack_rounds: u32::MAX,
        no_swing: false,
        clicks: 0.0,
        click_jitter: 0.0,
        crits: false,
        flood: 100,
        chat_every: 0,
        ack_rate: None,
        no_read: false,
        no_loaded: false,
        no_respawn: false,
        stdin_stop: false,
        reconnect: false,
        run: Vec::new(),
        height: 24.0,
        ground: false,
        raw: Vec::new(),
        give: Vec::new(),
        click: None,
        name: "Bot".into(),
        first_index: 0,
        report: None,
        capture: None,
        sealed_capture: None,
        brand: None,
        chunk_cache: None,
        timer: 1.0,
        far: 0,
        far_after: 3.0,
        far_inflight: usize::MAX,
        far_exit: false,
        far_follow: false,
        far_dump: None,
    };
    while let Some(arg) = args.next() {
        if arg == "-h" || arg == "--help" {
            print!("{HELP}");
            std::process::exit(0);
        }
        if arg == "--no-read" {
            o.no_read = true;
            continue;
        }
        if arg == "--no-swing" {
            o.no_swing = true;
            continue;
        }
        if arg == "--crits" {
            o.crits = true;
            continue;
        }
        if arg == "--stdin-stop" {
            o.stdin_stop = true;
            continue;
        }
        if arg == "--reconnect" {
            o.reconnect = true;
            continue;
        }
        if arg == "--no-respawn" {
            o.no_respawn = true;
            continue;
        }
        if arg == "--no-loaded" {
            o.no_loaded = true;
            continue;
        }
        if arg == "--ground" {
            o.ground = true;
            continue;
        }
        if arg == "--far-exit" {
            o.far_exit = true;
            continue;
        }
        if arg == "--far-follow" {
            o.far_follow = true;
            continue;
        }
        let value = args.next().ok_or(format!("{arg} needs a value"))?;
        let number = |what: &str| format!("{arg} needs {what}, not {value:?}");
        // A comparison with NaN is never true: what waits for it would never start, without a word.
        let from_zero = |what: &str| match value.parse::<f64>() {
            Ok(n) if n.is_finite() && n >= 0.0 => Ok(n),
            _ => Err(number(what)),
        };
        match arg.as_str() {
            "--server" => {
                (o.host, o.port) = server_address(&value).ok_or_else(|| number("HOST:PORT"))?;
            }
            "--bots" => o.bots = value.parse().map_err(|_| number("a number"))?,
            "--behaviour" => o.behaviour = value,
            "--survive-at" => {
                let coordinates: Vec<i32> = value
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .map_err(|_| number("X,Y,Z"))?;
                let [x, y, z]: [i32; 3] = coordinates.try_into().map_err(|_| number("X,Y,Z"))?;
                if x.unsigned_abs() > 29_000_000
                    || z.unsigned_abs() > 29_000_000
                    || !(-63..320).contains(&y)
                {
                    return Err(number("plot coordinates within the playable world"));
                }
                o.survive_at = Some([x, y, z]);
            }
            "--join-every" => {
                o.join_every = value.parse().map_err(|_| number("seconds"))?;
                if Duration::try_from_secs_f64(o.join_every).is_err() {
                    return Err(number("0 or more finite seconds"));
                }
            }
            "--seconds" => {
                o.seconds = value.parse().map_err(|_| number("seconds"))?;
                if o.seconds > MAX_SECONDS {
                    return Err(number(&format!("at most {MAX_SECONDS} seconds")));
                }
            }
            "--view-distance" => {
                o.view_distance = value.parse().map_err(|_| number("2 to 127"))?;
                if !(2..=127).contains(&o.view_distance) {
                    return Err(number("2 to 127"));
                }
            }
            "--seed" => o.seed = value.parse().map_err(|_| number("a number"))?,
            "--explore-speed" => {
                o.explore_speed = value.parse().map_err(|_| number("blocks a second"))?;
                if !o.explore_speed.is_finite() || o.explore_speed <= 0.0 {
                    return Err(number("positive finite blocks a second"));
                }
            }
            "--explore-distance" => {
                o.explore_distance = value.parse().map_err(|_| number("positive blocks"))?;
                if !o.explore_distance.is_finite() || o.explore_distance <= 0.0 {
                    return Err(number("positive finite blocks"));
                }
            }
            "--build-rate" => {
                o.build.blocks_per_second =
                    value.parse().map_err(|_| number("changes a second"))?;
                if !(0.0..=20.0).contains(&o.build.blocks_per_second) {
                    return Err(number("0 to 20 changes a second"));
                }
            }
            "--chest-every" | "--chat-every" | "--msg-every" => {
                let seconds: f64 = value.parse().map_err(|_| number("seconds"))?;
                if !(seconds == 0.0 || (1.0..=86_400.0).contains(&seconds)) {
                    return Err(number("0, or 1 to 86400 seconds"));
                }
                match arg.as_str() {
                    "--chest-every" => o.build.chest_every = seconds,
                    "--chat-every" => o.build.chat_every = seconds,
                    _ => o.build.msg_every = seconds,
                }
            }
            "--pvp" => o.pvp = value.parse().map_err(|_| number("true or false"))?,
            "--ack-mode" => {
                o.ack_rate = match value.as_str() {
                    "vanilla" => None,
                    "64" => Some(64.0),
                    _ => return Err(format!("--ack-mode {value}: use vanilla or 64")),
                };
            }
            "--flood" => o.flood = value.parse().map_err(|_| number("packets a tick"))?,
            "--say-every" => o.chat_every = value.parse().map_err(|_| number("ticks"))?,
            "--attack" => o.attack = Some(value),
            "--attack-after" => o.attack_after = from_zero("0 or more finite seconds")?,
            "--attack-rounds" => o.attack_rounds = value.parse().map_err(|_| number("a number"))?,
            "--clicks" => o.clicks = from_zero("0 or more finite clicks a second")?,
            "--click-jitter" => o.click_jitter = from_zero("a finite share, like 0.15")?,
            "--name" => o.name = value,
            "--report" => o.report = Some(value),
            "--capture" => o.capture = Some(value),
            "--sealed-capture" => o.sealed_capture = Some(value.into()),
            "--brand" => o.brand = Some(value),
            "--chunk-cache" => o.chunk_cache = Some(value.into()),
            "--far" => {
                o.far = value.parse().map_err(|_| number("chunks"))?;
                // A server offers at most this far (`lod_net::MAX_DISTANCE`), and the plan's
                // coverage loop stays far inside an i32 there.
                if o.far > FAR_MAX {
                    return Err(format!("--far {value}: at most {FAR_MAX} chunks"));
                }
            }
            "--first-index" => o.first_index = value.parse().map_err(|_| number("a number"))?,
            "--far-after" => o.far_after = from_zero("0 or more finite seconds")?,
            "--far-inflight" => {
                o.far_inflight = value.parse().map_err(|_| number("1 or more"))?;
                if o.far_inflight == 0 {
                    return Err(format!("--far-inflight {value}: 1 or more"));
                }
            }
            "--far-dump" => o.far_dump = Some(value),
            "--run" => {
                let (tick, command) = value
                    .split_once(':')
                    .ok_or_else(|| number("TICK:COMMAND"))?;
                let tick = tick.parse().map_err(|_| number("TICK:COMMAND"))?;
                o.run
                    .push((tick, command.trim_start_matches('/').to_owned()));
            }
            "--give" => {
                for part in value.split(',') {
                    let n: Vec<&str> = part.split(':').collect();
                    let parsed = match n[..] {
                        [s, i, c] => s.parse().ok().zip(i.parse().ok()).zip(c.parse().ok()),
                        _ => None,
                    };
                    let ((slot, item), count) = parsed.ok_or_else(|| number("SLOT:ID:COUNT"))?;
                    o.give.push((slot, item, count));
                }
            }
            "--click" => {
                let bad = || number("X,Y,Z:SLOT:BUTTON:MODE");
                let n: Vec<&str> = value.split(':').collect();
                let [at, slot, button, mode] = n[..] else {
                    return Err(bad());
                };
                let at: Vec<i32> = at
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .map_err(|_| bad())?;
                let at = <[i32; 3]>::try_from(at).map_err(|_| bad())?;
                let parse = |s: &str| s.parse::<i32>().map_err(|_| bad());
                o.click = Some((at, parse(slot)? as i16, parse(button)? as i8, parse(mode)?));
            }
            "--raw" => {
                for part in value.split(',') {
                    let bad = || number("TICK:ID:HEX");
                    let [tick, id, hex] = part.split(':').collect::<Vec<_>>()[..] else {
                        return Err(bad());
                    };
                    let body = (0..hex.len())
                        .step_by(2)
                        .map(|i| {
                            hex.get(i..i + 2)
                                .and_then(|b| u8::from_str_radix(b, 16).ok())
                        })
                        .collect::<Option<Vec<u8>>>()
                        .ok_or_else(bad)?;
                    o.raw.push((
                        tick.parse().map_err(|_| bad())?,
                        id.parse().map_err(|_| bad())?,
                        body,
                    ));
                }
            }
            "--height" => {
                o.height = value.parse().map_err(|_| number("blocks"))?;
                if !o.height.is_finite() {
                    return Err(number("finite blocks"));
                }
            }
            "--timer" => {
                o.timer = value.parse().map_err(|_| number("a speed, like 1.5"))?;
                if !(o.timer >= 0.1 && o.timer <= 20.0) {
                    return Err(format!("--timer {value}: use 0.1 to 20"));
                }
            }
            _ => return Err(format!("unknown option {arg}; --help lists them")),
        }
    }
    const BEHAVIOURS: &[&str] = &[
        "scatter",
        "idle",
        "walk",
        "explore",
        "fight",
        "build",
        "survive",
        "mixed",
        "stand",
        "roam",
        "hotbar",
        "flood-move",
        "flood-acks",
        "flood-packets",
        "flood-chunks",
        "flood-use",
        "flood-click",
        "flood-suggest",
        "flood-book",
        "flood-sign",
        "flood-recipe",
    ];
    if !BEHAVIOURS.contains(&o.behaviour.as_str()) {
        return Err(format!(
            "--behaviour {}: use idle, walk, explore, fight, build, survive, mixed or a flood behaviour (--help lists them)",
            o.behaviour
        ));
    }
    if o.behaviour == "survive" && (o.survive_at.is_none() || o.timer != 1.0 || o.no_read) {
        return Err("survive requires --survive-at, reads server state and runs at 20 Hz".into());
    }
    if o.sealed_capture.is_some() && (o.capture.is_some() || o.host != "127.0.0.1" || o.no_read) {
        return Err("--sealed-capture requires a reading loopback bot without --capture".into());
    }
    if o.reconnect && (o.capture.is_some() || o.sealed_capture.is_some()) {
        return Err(
            "--reconnect can't record a capture: each connection would overwrite it".into(),
        );
    }
    Ok(o)
}

/// What one bot is doing, shared between its reader and its ticks.
#[derive(Default)]
struct Bot {
    fixture_tick: AtomicU64,
    explore_complete: AtomicBool,
    server_time: Mutex<Option<i64>>,
    online: AtomicBool,
    chunks: AtomicU64,
    /// Chunks received while the bot already held them (no ForgetLevelChunk in between).
    resent: AtomicU64,
    /// Different chunks received over the run.
    unique: AtomicU64,
    /// Which those are, across every connection.
    seen: Mutex<HashSet<(i32, i32)>>,
    /// --reconnect: the last event said was `ready`.
    said_ready: AtomicBool,
    forgotten: AtomicU64,
    /// Teleports after the spawn one that land near the bot or its anchor: the server refused a move.
    pulled_back: AtomicU64,
    /// Those pull-backs by kind (early, repeat, isolated, jump) and the early deaths (src/pulls.rs).
    pulls: pulls::Pulls,
    /// Ticks the bot couldn't move because it didn't hold its chunk yet.
    waited: AtomicU64,
    /// Attack packets sent (fight bots and --attack).
    attacks: AtomicU64,
    /// The entities the server tells the bot about (fight bots only).
    entities: Mutex<Entities>,
    /// The chunks the bot holds (ClientChunkCache).
    held: Mutex<HashSet<(i32, i32)>>,
    /// Where the server last put the bot (a teleport), to start from.
    teleport: Mutex<Option<[f64; 3]>>,
    /// Where a teleport that moved the bot far put it (`re_anchor`): its walk's new anchor. Set with `teleport`.
    moved: Mutex<Option<[f64; 3]>>,
    /// Where the bot last told the server it is (its last move).
    sent: Mutex<Option<[f64; 3]>>,
    error: Mutex<Option<String>>,
    joined_after_ms: AtomicU64,
    /// Each connection's byte counters (wire bytes, after compression and encryption).
    counters: Mutex<Vec<Arc<Counters>>>,
    /// The bot stopped reading (--no-read).
    deaf: AtomicBool,
    /// A proxy sent the connection back to configuration: the bot sends nothing of the play state until it is over.
    configuring: AtomicBool,
    /// `--attack`: each target's UUID and, once AddEntity showed it, its entity id.
    target: Mutex<Vec<(u128, Option<i32>)>>,
    /// The last SetHealth.
    health: Mutex<Option<f32>>,
    /// The server's most recent cache centre. Movement is predicted and can be a chunk ahead.
    cache_center: Mutex<Option<(i32, i32)>>,
    /// The bot holds every chunk round the cache centre out to the view distance less one (checked once a
    /// second): its view has loaded. The report's `ready` counts these.
    ready: AtomicBool,
    /// A proxy logged the bot in again: it says it is loaded once the server places it.
    relogged: AtomicBool,
    /// --no-respawn: the bot stays dead.
    no_respawn: AtomicBool,
    /// Respawn requests sent (SetHealth reached 0).
    respawns: AtomicU64,
    survival: Option<Mutex<survive::State>>,
    /// --far: the far terrain it asks for.
    far: far::Far,
    /// --chunk-cache: the chunks it keeps.
    chunk_cache: Option<chunks::Cache>,
    /// Chunks a reference stood for.
    referenced: AtomicU64,
    /// What a build bot did, and what the server told it of it.
    build: build::Seen,
}

impl Bot {
    /// Forgets what the last connection told, as a client does at a new login.
    fn forget_level(&self) {
        if let Some(cache) = &self.chunk_cache {
            cache.reset();
        }
        *lock(&self.cache_center) = None;
        lock(&self.held).clear();
        *lock(&self.teleport) = None;
        *lock(&self.moved) = None;
        *lock(&self.entities) = Default::default();
        self.ready.store(false, Ordering::Relaxed);
    }

    fn view_loaded(&self, here: (i32, i32), reach: i32) -> bool {
        let (x, z) = lock(&self.cache_center).unwrap_or(here);
        let held = lock(&self.held);
        held.contains(&here)
            && (-reach..=reach)
                .all(|dx| (-reach..=reach).all(|dz| held.contains(&(x + dx, z + dz))))
    }

    fn bytes_in(&self) -> u64 {
        lock(&self.counters)
            .iter()
            .map(|c| c.bytes_in.load(Ordering::Relaxed).max(0) as u64)
            .sum()
    }
    fn bytes_out(&self) -> u64 {
        lock(&self.counters)
            .iter()
            .map(|c| c.bytes_out.load(Ordering::Relaxed).max(0) as u64)
            .sum()
    }
}

/// Nearest-rank percentile (`p` in 0..=100) of an ascending-sorted slice; 0 when it is empty.
fn percentile(sorted: &[u64], p: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (p * sorted.len() as u64).div_ceil(100).max(1) as usize;
    sorted[rank - 1]
}

/// Join-time summary in milliseconds over the bots that got in: count, p50, p99 and max.
fn join_summary(mut times: Vec<u64>) -> serde_json::Value {
    times.sort_unstable();
    json!({
        "count": times.len(),
        "p50_ms": percentile(&times, 50),
        "p99_ms": percentile(&times, 99),
        "max_ms": times.last().copied().unwrap_or(0),
    })
}

/// An `--attack` target's UUID: a UUID as written (`8-4-4-4-12` hex), else
/// the offline UUID of the player with that name (a name has no `-`).
fn target_uuid(name: &str) -> u128 {
    let hex = name.replace('-', "");
    match u128::from_str_radix(&hex, 16) {
        Ok(uuid) if name.contains('-') && hex.len() == 32 => uuid,
        _ => offline_uuid(name),
    }
}

/// A small deterministic generator (SplitMix64), so every run moves the bots the same way.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Vanilla's bare-hand attack speed is 4 a second: a full-strength swing every 20 / 4 ticks.
/// The farthest `--far`: what a server offers at most (`horizon-lod-distance`, 1024 chunks).
const FAR_MAX: u32 = 1024;
/// The longest `--seconds`: a century. The clock can't hold a time much further off.
const MAX_SECONDS: u64 = 100 * 365 * 24 * 60 * 60;

const ATTACK_COOLDOWN_TICKS: u32 = 5;
/// How far, in blocks, a fight bot strikes (the survival entity interaction range is 3).
const ATTACK_REACH: f64 = 2.5;
/// A fight bot walks up to this horizontal distance, so it does not stand inside its target.
const CLOSE_IN: f64 = 1.5;
/// Walking speed in blocks a tick.
const FIGHT_STEP: f64 = 0.215;
/// `LivingEntity.DATA_HEALTH_ID`: only living entities carry it, and it is sent once it differs from 1.
const HEALTH_DATA: u8 = 9;

/// What a fight bot knows of one entity.
#[derive(Clone, Debug, PartialEq)]
struct Tracked {
    uuid: u128,
    pos: [f64; 3],
    /// Set once the server sends the health of the entity, which only living entities have.
    health: Option<f32>,
}

/// The entities around a bot, from AddEntity, the move packets, SetEntityData and RemoveEntities.
/// Ordered by id, so ties between equally near targets always go to the same entity.
#[derive(Default)]
struct Entities(BTreeMap<i32, Tracked>);

impl Entities {
    fn update(&mut self, id: i32, body: &[u8]) {
        let Ok(packet) = play::Clientbound::decode(id, body) else {
            return;
        };
        match packet {
            play::Clientbound::AddEntity(p) => {
                self.0.insert(
                    p.id,
                    Tracked {
                        uuid: p.uuid,
                        pos: p.position,
                        health: None,
                    },
                );
            }
            play::Clientbound::MoveEntityPos(play::MoveEntityPos(m))
            | play::Clientbound::MoveEntityPosRot(play::MoveEntityPosRot(m)) => {
                if let (Some(e), Some(delta)) = (self.0.get_mut(&m.id), &m.delta) {
                    e.pos = delta.end(e.pos);
                }
            }
            play::Clientbound::EntityPositionSync(p) => {
                if let Some(e) = self.0.get_mut(&p.id) {
                    e.pos = p.path.end();
                }
            }
            play::Clientbound::SetEntityData(p) => {
                if let Some(e) = self.0.get_mut(&p.id) {
                    for (index, _, value) in &p.values {
                        if *index == HEALTH_DATA
                            && let entity_data::Value::Float(health) = value
                        {
                            e.health = Some(*health);
                        }
                    }
                }
            }
            play::Clientbound::RemoveEntities(p) => {
                for id in p.ids {
                    self.0.remove(&id);
                }
            }
            _ => {}
        }
    }

    /// The nearest living entity that is not dead; other bots only when `pvp`.
    fn nearest(&self, from: [f64; 3], pvp: bool, bots: &HashSet<u128>) -> Option<(i32, [f64; 3])> {
        let mut best: Option<(f64, i32, [f64; 3])> = None;
        for (id, e) in &self.0 {
            if !e.health.is_some_and(|h| h > 0.0) || (!pvp && bots.contains(&e.uuid)) {
                continue;
            }
            let d = distance(from, e.pos);
            if best.is_none_or(|(b, ..)| d < b) {
                best = Some((d, *id, e.pos));
            }
        }
        best.map(|(_, id, pos)| (id, pos))
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A sword's attack speed is 1.6 a second: full strength 20 / 1.6 = 12.5 ticks after a swing.
const SWORD_COOLDOWN_TICKS: u32 = 13;
/// `LivingEntity.getJumpPower`: a jump's first upward motion, in blocks a tick.
const JUMP_POWER: f64 = 0.42;

/// `--crits`: a fight bot that swings at a sword's full strength and jumps into every other swing, so
/// it lands while falling (`Player.attack`'s critical hit: falling, not on the ground, full strength),
/// and the next one from the ground (a sweep: on the ground, full strength, a sword).
#[derive(Default)]
struct Crits {
    /// Vertical motion while in the air (`LivingEntity.travel`: minus 0.08 a tick, times 0.98).
    jump: Option<f64>,
    ground: f64,
    /// The next swing is the jumped one.
    crit_next: bool,
}

impl Crits {
    fn airborne(&self) -> bool {
        self.jump.is_some()
    }

    /// One tick: walk up to the target and, with a full cooldown, strike; jump ahead of a crit's swing.
    fn tick(
        &mut self,
        pos: &mut [f64; 3],
        target: (i32, [f64; 3]),
        since: &mut u32,
    ) -> Option<i32> {
        if let Some(v) = self.jump {
            pos[1] += v;
            if pos[1] <= self.ground {
                pos[1] = self.ground;
                self.jump = None;
            } else {
                self.jump = Some((v - 0.08) * 0.98);
            }
        } else {
            self.ground = pos[1];
            // A jump takes 6 ticks to its top: start it so the cooldown ends on the way down.
            if self.crit_next && *since + 8 >= SWORD_COOLDOWN_TICKS {
                self.jump = Some(JUMP_POWER);
            }
        }
        let falling = self.jump.is_some_and(|v| v < 0.0);
        if self.crit_next && !falling {
            *since = since.saturating_add(1);
            fight_step(pos, target.1);
            return None;
        }
        let hit = fight_tick(pos, target, since, SWORD_COOLDOWN_TICKS);
        if hit.is_some() {
            self.crit_next = !self.crit_next;
        }
        hit
    }
}

/// One tick of a fighting bot with a target: walk up to it, and strike once the cooldown is over.
/// Returns the entity to attack. `since_attack` counts ticks since the last swing.
fn fight_tick(
    pos: &mut [f64; 3],
    target: (i32, [f64; 3]),
    since_attack: &mut u32,
    cooldown: u32,
) -> Option<i32> {
    *since_attack = since_attack.saturating_add(1);
    let (id, at) = target;
    fight_step(pos, at);
    if *since_attack >= cooldown && distance(*pos, at) <= ATTACK_REACH {
        *since_attack = 0;
        return Some(id);
    }
    None
}

/// Walk toward `at`, stopping `CLOSE_IN` short of it.
fn fight_step(pos: &mut [f64; 3], at: [f64; 3]) {
    let (dx, dz) = (at[0] - pos[0], at[2] - pos[2]);
    let horizontal = dx.hypot(dz);
    if horizontal > CLOSE_IN {
        let step = FIGHT_STEP.min(horizontal - CLOSE_IN);
        pos[0] += dx / horizontal * step;
        pos[2] += dz / horizontal * step;
    }
}

/// One tick of walking to random points around the spawn, at sprint speed (5.6 blocks a second).
fn walk_step(
    pos: &mut [f64; 3],
    target: &mut [f64; 3],
    spawn: [f64; 3],
    cruise: f64,
    random: &mut Random,
) {
    let (dx, dz) = (target[0] - pos[0], target[2] - pos[2]);
    let distance = dx.hypot(dz);
    if distance < 1.0 {
        let angle = random.unit() * std::f64::consts::TAU;
        let reach = 8.0 + random.unit() * 40.0;
        *target = [
            spawn[0] + angle.cos() * reach,
            cruise,
            spawn[2] + angle.sin() * reach,
        ];
    } else {
        let step = 0.28_f64.min(distance);
        pos[0] += dx / distance * step;
        pos[2] += dz / distance * step;
    }
}

/// How far a teleport lands from the bot for vanilla's client to take it as a jump rather than a correction
/// (`ClientPacketListener.setValuesFromPositionPacket`: a distance squared over 4096). It is also past the
/// farthest a walking bot gets from its anchor (`walk_step`: 8 + 40 blocks).
const FAR_TELEPORT: f64 = 64.0;

/// The anchor a teleport to `to` gives the bot when it lands more than FAR_TELEPORT from both where the bot is
/// (`at`) and its `anchor`: the server moved it (a /tp), so its walk centres there and it wasn't pulled back.
/// A pull-back lands where the server last accepted the bot: near where it is, or at its anchor when the
/// server refused every move (flood-move, whose moves are each 64 to 256 blocks).
fn re_anchor(anchor: [f64; 3], at: [f64; 3], to: [f64; 3]) -> Option<[f64; 3]> {
    (distance(at, to) > FAR_TELEPORT && distance(anchor, to) > FAR_TELEPORT).then_some(to)
}

/// One bot thread that panics poisons the locks it held; the others and the report go on.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn raw(id: i32, write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(id);
    write(&mut w);
    w.data
}

/// Item ids of the pinned version (26.3's item registry).
const STONE: i32 = 1;
const WRITABLE_BOOK: i32 = 1371;

/// The `i`th packet of a costly flood this tick, the bot at `pos`; none for other behaviours.
fn costly(
    behaviour: Behaviour,
    i: usize,
    sequence: i32,
    pos: [f64; 3],
    random: &mut Random,
) -> Option<Vec<u8>> {
    use ids::play::serverbound as sb;
    static LONG_COMMAND: LazyLock<String> =
        LazyLock::new(|| format!("/msg {}", "x".repeat(30_000)));
    static BOOK: LazyLock<Vec<u8>> = LazyLock::new(|| {
        play::Serverbound::EditBook(play::EditBook {
            slot: 0,
            pages: vec!["a".repeat(1024); 100],
            title: None,
        })
        .encode()
    });
    let block = pos.map(|v| v.floor() as i32);
    let packet = match behaviour {
        Behaviour::FloodUse => {
            // A block within reach: place stone there, or break what is there.
            let at = [0, 1, 2].map(|k| block[k] + (random.unit() * 7.0) as i32 - 3);
            if i.is_multiple_of(2) {
                play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos: at,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence,
                })
            } else {
                play::Serverbound::PlayerAction(play::PlayerAction {
                    action: 0,
                    pos: at,
                    direction: 1,
                    sequence,
                })
            }
        }
        Behaviour::FloodClick => play::Serverbound::ContainerClick(play::ContainerClick {
            container: 0,
            state: 0,
            slot: 36 + (i % 9) as i16,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        }),
        Behaviour::FloodSuggest => {
            let text = if i.is_multiple_of(2) {
                "/"
            } else {
                LONG_COMMAND.as_str()
            };
            return Some(raw(sb::COMMAND_SUGGESTION, |w| {
                w.varint(sequence);
                w.string(text);
            }));
        }
        Behaviour::FloodBook => return Some(BOOK.clone()),
        Behaviour::FloodSign => play::Serverbound::SignUpdate(play::SignUpdate {
            pos: [block[0], block[1] - 1, block[2]],
            lines: std::array::from_fn(|_| "a".repeat(384)),
            front: true,
        }),
        Behaviour::FloodRecipe => play::Serverbound::PlaceRecipe(recipes::PlaceRecipe {
            container: 0,
            recipe: (i % 2042) as i32,
            use_max: true,
        }),
        _ => return None,
    };
    Some(packet.encode())
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Handshake, offline login and configuration; returns the connection in the play state.
fn join(
    o: &Options,
    name: &str,
    far: &far::Far,
    cache: Option<&chunks::Cache>,
) -> Result<Connection, String> {
    // Under `--reconnect` a server still loading is waited for as vanilla's client waits (30 s), not left
    // with a half-made login behind.
    let wait = Duration::from_secs(if o.reconnect { 30 } else { 10 });
    let mut c = Connection::connect(&o.host, o.port, wait).map_err(err)?;
    c.send(
        &handshake::Serverbound::Intention(Intention {
            protocol: PROTOCOL_VERSION,
            host: o.host.clone(),
            port: o.port,
            intent: handshake::LOGIN,
        })
        .encode(),
    )
    .map_err(err)?;
    c.send(
        &login::Serverbound::Hello(ServerHello {
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    )
    .map_err(err)?;
    let mut pending_compression = None;
    loop {
        let (id, body) = c.recv().map_err(err)?;
        match login::Clientbound::decode(id, &body).map_err(err)? {
            login::Clientbound::SetupCompression(p) => pending_compression = Some(p.threshold),
            login::Clientbound::LoginFinished(p) => {
                if p.options & OPTION_COMPRESSION != 0 {
                    let threshold =
                        pending_compression.ok_or("compression was enabled without a threshold")?;
                    c.set_compression_inbound(threshold);
                }
                c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                    .map_err(err)?;
                if p.options & OPTION_COMPRESSION != 0 {
                    let threshold =
                        pending_compression.ok_or("compression was enabled without a threshold")?;
                    c.set_compression_outbound(threshold);
                }
                break;
            }
            login::Clientbound::Disconnect(p) => return Err(format!("refused: {}", p.reason_json)),
            login::Clientbound::Key(_) => {
                return Err("the server is in online mode; bots need online-mode=false".into());
            }
            login::Clientbound::ApplyOptions(_) => {
                return Err(
                    "the server enabled connection options; bots need online-mode=false".into(),
                );
            }
            login::Clientbound::CustomQuery(p) => c
                .send(
                    &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                        transaction: p.transaction,
                        payload: None,
                    })
                    .encode(),
                )
                .map_err(err)?,
            login::Clientbound::CookieRequest(p) => c
                .send(
                    &login::Serverbound::CookieResponse(login::CookieResponse {
                        key: p.key,
                        payload: None,
                    })
                    .encode(),
                )
                .map_err(err)?,
            login::Clientbound::Unknown(..) => {}
        }
    }
    c.send(
        &configuration::Serverbound::ClientInformation(configuration::ClientInformation::new(
            o.view_distance,
        ))
        .encode(),
    )
    .map_err(err)?;
    // ClientBrandRetriever: vanilla's client says "vanilla", Horizon's "horizon".
    if let Some(brand) = &o.brand {
        let mut w = Writer::new();
        w.string(brand);
        c.send(
            &configuration::Serverbound::CustomPayload(configuration::CustomPayload {
                channel: "minecraft:brand".into(),
                data: w.data,
            })
            .encode(),
        )
        .map_err(err)?;
    }
    configure(o.brand.as_deref(), far, cache, &mut c)?;
    Ok(c)
}

/// A connection in the configuration phase, as `configure` reads and answers it.
trait Phase {
    fn recv(&mut self) -> Result<(i32, Vec<u8>), String>;
    fn send(&mut self, body: &[u8]) -> Result<(), String>;
}
impl Phase for Connection {
    fn recv(&mut self) -> Result<(i32, Vec<u8>), String> {
        Connection::recv(self).map_err(err)
    }
    fn send(&mut self, body: &[u8]) -> Result<(), String> {
        Connection::send(self, body).map_err(err)
    }
}
/// The play loop's halves, when a proxy sends the connection back to configuration (`read`).
struct Reconfiguring<'a>(
    &'a mut horizon_protocol::connection::ConnReader,
    &'a Mutex<ConnWriter>,
);
impl Phase for Reconfiguring<'_> {
    fn recv(&mut self) -> Result<(i32, Vec<u8>), String> {
        self.0.recv().map_err(err)
    }
    fn send(&mut self, body: &[u8]) -> Result<(), String> {
        lock(self.1).send(body).map_err(err)
    }
}

/// Answers the server's configuration, up to its FinishConfiguration: at a join, and again when a
/// proxy's next server configures the connection a second time.
fn configure(
    brand: Option<&str>,
    far: &far::Far,
    cache: Option<&chunks::Cache>,
    phase: &mut impl Phase,
) -> Result<(), String> {
    use ids::configuration::clientbound as cb;
    if let Some(cache) = cache {
        cache.close();
    }
    loop {
        let (id, body) = phase.recv()?;
        let reply = match id {
            cb::SELECT_KNOWN_PACKS
            | cb::CUSTOM_PAYLOAD
            | cb::KEEP_ALIVE
            | cb::PING
            | cb::CODE_OF_CONDUCT
            | cb::COOKIE_REQUEST
            | cb::DISCONNECT
            | cb::FINISH_CONFIGURATION => {
                match configuration::Clientbound::decode(id, &body).map_err(err)? {
                    configuration::Clientbound::CustomPayload(p) => {
                        // The far terrain offer: the limits the bot keeps to.
                        if p.channel == far::CHANNEL {
                            far.offered(&p.data);
                            continue;
                        }
                        let answer = match cache {
                            Some(cache) if p.channel == horizon_protocol::chunk_ref::CHANNEL => {
                                cache.answer(&p.data)?
                            }
                            _ => raw_protocol_answer(brand, &p)?,
                        };
                        let Some(answer) = answer else {
                            continue;
                        };
                        configuration::Serverbound::CustomPayload(answer)
                    }
                    configuration::Clientbound::SelectKnownPacks(p) => {
                        configuration::Serverbound::SelectKnownPacks(p)
                    }
                    configuration::Clientbound::KeepAlive(p) => {
                        configuration::Serverbound::KeepAlive(p)
                    }
                    configuration::Clientbound::Ping(p) => configuration::Serverbound::Pong(p),
                    configuration::Clientbound::CodeOfConduct(_) => {
                        configuration::Serverbound::AcceptCodeOfConduct(Empty)
                    }
                    configuration::Clientbound::CookieRequest(p) => {
                        configuration::Serverbound::CookieResponse(configuration::CookieResponse {
                            key: p.key,
                            payload: None,
                        })
                    }
                    configuration::Clientbound::Disconnect(p) => {
                        let reason = horizon_protocol::text::plain(&p.reason, &Default::default());
                        return Err(format!("disconnected during configuration: {reason}"));
                    }
                    configuration::Clientbound::FinishConfiguration(_) => {
                        phase.send(
                            &configuration::Serverbound::FinishConfiguration(Empty).encode(),
                        )?;
                        return Ok(());
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        phase.send(&reply.encode())?;
    }
}

/// Only a bot claiming Horizon support answers the fork's raw-protocol Query.
fn raw_protocol_answer(
    brand: Option<&str>,
    payload: &configuration::CustomPayload,
) -> Result<Option<configuration::CustomPayload>, String> {
    use horizon_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
    if brand != Some("horizon") || payload.channel != CHANNEL {
        return Ok(None);
    }
    match Control::decode(&payload.data).map_err(err)? {
        Control::Query => Ok(Some(configuration::CustomPayload {
            channel: CHANNEL.into(),
            data: Control::Offer(Manifest::default()).encode().map_err(err)?,
        })),
        Control::Offer(_) => Ok(None),
    }
}

/// What a chunk costs the game's batch timer. The game times a batch by the work its polls did, not the
/// wait for its bytes; a bot does no such work, so `--brand horizon` counts this much a chunk instead. It
/// reproduces what the game asked for offscreen on 16 threads: 5.2 chunks a tick, rising to about 25.
const GAME_TIME_PER_CHUNK: Duration = Duration::from_micros(250);

/// `--capture`: one record per play packet, little-endian: u32 milliseconds since the
/// bot joined, i32 packet id, u32 body length, then the body (without the id).
struct Capture {
    out: std::io::BufWriter<std::fs::File>,
    start: Instant,
    /// The second last flushed: the process may end before the reader thread does.
    flushed: u32,
}
impl Capture {
    fn create(path: &str) -> Option<Self> {
        match std::fs::File::create(path) {
            Ok(file) => Some(Self {
                out: std::io::BufWriter::new(file),
                start: Instant::now(),
                flushed: 0,
            }),
            Err(e) => {
                eprintln!("--capture {path}: {e}");
                None
            }
        }
    }
    fn record(&mut self, id: i32, body: &[u8]) {
        use std::io::Write;
        let ms = self.start.elapsed().as_millis() as u32;
        let mut head = [0u8; 12];
        head[..4].copy_from_slice(&ms.to_le_bytes());
        head[4..8].copy_from_slice(&id.to_le_bytes());
        head[8..].copy_from_slice(&(body.len() as u32).to_le_bytes());
        let _ = self
            .out
            .write_all(&head)
            .and_then(|()| self.out.write_all(body));
        if ms / 1000 != self.flushed {
            self.flushed = ms / 1000;
            let _ = self.out.flush();
        }
    }
}

enum Recording {
    Replay(Capture),
    Fixture(horizon_protocol::fixture::Transcript),
}

/// Reads the play state: answers what a client must answer, counts chunks, records teleports.
fn read(
    mut reader: horizon_protocol::connection::ConnReader,
    writer: Arc<Mutex<ConnWriter>>,
    bot: Arc<Bot>,
    track: bool,
    ack_rate: Option<f32>,
    mut capture: Option<Recording>,
    brand: Option<String>,
) {
    use ids::play::clientbound as cb;
    use ids::play::serverbound as sb;
    let send = |body: Vec<u8>| lock(&writer).send(&body);
    let mut batch = ChunkBatchSizeCalculator::default();
    let as_game = brand.as_deref() == Some("horizon");
    // The spot the bot's walk centres on, as the teleports tell it: the spawn (the first), then the last far one.
    let mut anchor: Option<[f64; 3]> = None;
    loop {
        if bot.deaf.load(Ordering::Relaxed) {
            while bot.online.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(100));
            }
            return;
        }
        let (mut id, mut body) = match reader.recv() {
            Ok(packet) => packet,
            Err(e) => {
                if bot.online.swap(false, Ordering::SeqCst) {
                    *lock(&bot.error) = Some(e.to_string());
                } else if let Some(Recording::Fixture(log)) = capture {
                    // Only the writer can take this reader offline while it
                    // waits for a packet. A failed write must never seal.
                    if lock(&bot.error).is_some() {
                        return;
                    }
                    if !e.is_end_of_stream() || !reader.at_frame_boundary() {
                        *lock(&bot.error) = Some("incomplete fixture".into());
                    } else if let Err(e) = log.finish(bot.fixture_tick.load(Ordering::Relaxed), 0) {
                        *lock(&bot.error) = Some(format!("sealing fixture: {e}"));
                    }
                }
                return;
            }
        };
        // A reference is taken as the chunk it stands for.
        if let Some(cache) = &bot.chunk_cache {
            if id == cb::CUSTOM_PAYLOAD {
                let mut r = Reader::new(&body);
                if r.string(32767)
                    .is_ok_and(|channel| channel == horizon_protocol::chunk_ref::CHANNEL)
                {
                    match cache.message(&body[body.len() - r.remaining()..]) {
                        chunks::Play::Nothing => {}
                        chunks::Play::Chunk(chunk) => {
                            bot.referenced.fetch_add(1, Ordering::Relaxed);
                            (id, body) = (cb::LEVEL_CHUNK_WITH_LIGHT, chunk);
                        }
                        chunks::Play::Miss(miss) => {
                            let _ = send(play::Serverbound::CustomPayload(miss).encode());
                        }
                    }
                }
            } else if id == cb::LEVEL_CHUNK_WITH_LIGHT {
                cache.keep(&body);
            }
        }
        match &mut capture {
            Some(Recording::Replay(c)) => c.record(id, &body),
            Some(Recording::Fixture(log)) => {
                if let Err(e) = log.record(bot.fixture_tick.load(Ordering::Relaxed), id, &body) {
                    *lock(&bot.error) = Some(format!("writing fixture: {e}"));
                    bot.online.store(false, Ordering::SeqCst);
                    return;
                }
            }
            None => {}
        }
        bot.build.packet(id, &body);
        if let Some(state) = &bot.survival
            && matches!(
                id,
                cb::LOGIN
                    | cb::OPEN_SCREEN
                    | cb::CONTAINER_CLOSE
                    | cb::CONTAINER_SET_CONTENT
                    | cb::CONTAINER_SET_SLOT
                    | cb::SET_PLAYER_INVENTORY
                    | cb::SET_HEALTH
                    | cb::RESPAWN
                    | cb::TAKE_ITEM_ENTITY
                    | cb::BLOCK_UPDATE
            )
            && let Ok(packet) = play::Clientbound::decode(id, &body)
        {
            lock(state).packet(packet);
        }
        let mut r = Reader::new(&body);
        let sent = match id {
            cb::SET_TIME => {
                *lock(&bot.server_time) = r.i64().ok();
                // Only the periodic update (every 20 ticks, no clocks) samples
                // the delay series: a clock jump or rate change also sends one,
                // halfway between periodics, which is not packet delay.
                if matches!(
                    play::Clientbound::decode(id, &body),
                    Ok(play::Clientbound::SetTime(t)) if t.clocks.is_empty()
                ) {
                    bot.far.time_packet();
                }
                Ok(())
            }
            cb::CUSTOM_PAYLOAD => {
                let mut sent = Ok(());
                if r.string(32767).is_ok_and(|channel| channel == far::CHANNEL) {
                    bot.far.reply(&body[body.len() - r.remaining()..]);
                    // The next requests go as soon as a reply makes room, not on the next tick.
                    for data in bot.far.requests() {
                        sent = send(
                            play::Serverbound::CustomPayload(configuration::CustomPayload {
                                channel: far::CHANNEL.into(),
                                data,
                            })
                            .encode(),
                        );
                    }
                }
                sent
            }
            cb::KEEP_ALIVE => match r.i64() {
                Ok(v) => send(raw(sb::KEEP_ALIVE, |w| w.i64(v))),
                Err(_) => Ok(()),
            },
            cb::PING => match r.i32() {
                Ok(v) => send(raw(sb::PONG, |w| w.i32(v))),
                Err(_) => Ok(()),
            },
            cb::SET_CHUNK_CACHE_CENTER => {
                if let (Ok(x), Ok(z)) = (r.varint(), r.varint()) {
                    *lock(&bot.cache_center) = Some((x, z));
                }
                Ok(())
            }
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                bot.chunks.fetch_add(1, Ordering::Relaxed);
                if let (Ok(x), Ok(z)) = (r.i32(), r.i32()) {
                    if !lock(&bot.held).insert((x, z)) {
                        bot.resent.fetch_add(1, Ordering::Relaxed);
                    }
                    if lock(&bot.seen).insert((x, z)) {
                        bot.unique.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(())
            }
            cb::FORGET_LEVEL_CHUNK => {
                if let Ok(play::Clientbound::ForgetLevelChunk(p)) =
                    play::Clientbound::decode(id, &body)
                    && lock(&bot.held).remove(&(p.pos[0], p.pos[1]))
                {
                    bot.forgotten.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            }
            cb::ADD_ENTITY => {
                if let Ok(play::Clientbound::AddEntity(p)) = play::Clientbound::decode(id, &body) {
                    for target in lock(&bot.target).iter_mut() {
                        if target.0 == p.uuid {
                            target.1 = Some(p.id);
                        }
                    }
                }
                if track {
                    lock(&bot.entities).update(id, &body);
                }
                Ok(())
            }
            cb::RESPAWN => {
                // A new level (or a respawn): vanilla's client drops its chunks and the server sends them again.
                *lock(&bot.cache_center) = None;
                lock(&bot.held).clear();
                bot.ready.store(false, Ordering::Relaxed);
                Ok(())
            }
            cb::SET_HEALTH => {
                if let Ok(play::Clientbound::SetHealth(p)) = play::Clientbound::decode(id, &body) {
                    *lock(&bot.health) = Some(p.health);
                    if wants_respawn(p.health) {
                        bot.pulls.died();
                    }
                    if wants_respawn(p.health) && !bot.no_respawn.load(Ordering::Relaxed) {
                        // The death screen's button: ServerboundClientCommandPacket, action 0.
                        let _ = send(
                            play::Serverbound::ClientCommand(play::ClientCommand { action: 0 })
                                .encode(),
                        );
                        bot.respawns.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(())
            }
            cb::CHUNK_BATCH_START => {
                batch.on_batch_start();
                Ok(())
            }
            cb::CHUNK_BATCH_FINISHED => {
                let size = r.varint().unwrap_or(0);
                let desired = if as_game {
                    batch.on_batch_took(size, GAME_TIME_PER_CHUNK * size.max(0) as u32)
                } else {
                    batch.on_batch_finished(size)
                };
                send(
                    play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                        chunks_per_tick: ack_rate.unwrap_or(desired),
                    })
                    .encode(),
                )
            }
            cb::PLAYER_POSITION => match play::Clientbound::decode(id, &body) {
                Ok(play::Clientbound::PlayerPosition(p)) => {
                    let mut at = lock(&bot.teleport);
                    let previous = at.unwrap_or([0.0; 3]);
                    // Relative flags: X 1, Y 2, Z 4.
                    let pos: [f64; 3] = std::array::from_fn(|i| {
                        if p.relatives & (1 << i) != 0 {
                            previous[i] + p.position[i]
                        } else {
                            p.position[i]
                        }
                    });
                    *at = Some(pos);
                    match anchor {
                        None => {
                            anchor = Some(pos);
                            bot.pulls.begin_life();
                        }
                        Some(old) => {
                            let last = lock(&bot.sent).unwrap_or(old);
                            if let Some(new) = re_anchor(old, last, pos) {
                                // Under the `teleport` lock, so the bot takes both together.
                                anchor = Some(new);
                                *lock(&bot.moved) = Some(new);
                            } else {
                                bot.pulled_back.fetch_add(1, Ordering::Relaxed);
                                bot.pulls.note(pulls::sideways(last, pos));
                            }
                        }
                    }
                    send(
                        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
                            id: p.teleport,
                            x: pos[0],
                            y: pos[1],
                            z: pos[2],
                            yaw: p.yaw,
                            pitch: p.pitch,
                        })
                        .encode(),
                    )
                }
                _ => Ok(()),
            },
            cb::MOVE_ENTITY_POS
            | cb::MOVE_ENTITY_POS_ROT
            | cb::ENTITY_POSITION_SYNC
            | cb::SET_ENTITY_DATA
            | cb::REMOVE_ENTITIES
                if track =>
            {
                lock(&bot.entities).update(id, &body);
                Ok(())
            }
            // A proxy's next server (`[proxy]`, a restart): the client acknowledges, is configured again
            // (the proxy replays what it said at its first login) and play goes on.
            cb::START_CONFIGURATION => {
                bot.configuring.store(true, Ordering::SeqCst);
                bot.forget_level();
                bot.relogged.store(true, Ordering::SeqCst);
                anchor = None;
                bot.far.reconfiguring();
                // The writer's lock is let go before `configure` takes it again for each answer.
                let acknowledged = lock(&writer)
                    .send(&play::Serverbound::ConfigurationAcknowledged(Empty).encode())
                    .map_err(err);
                let again = acknowledged.and_then(|()| {
                    configure(
                        brand.as_deref(),
                        &bot.far,
                        bot.chunk_cache.as_ref(),
                        &mut Reconfiguring(&mut reader, &writer),
                    )
                });
                bot.configuring.store(false, Ordering::SeqCst);
                bot.far.reconfigured();
                match again {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        bot.online.store(false, Ordering::SeqCst);
                        *lock(&bot.error) = Some(format!("configuring again: {e}"));
                        return;
                    }
                }
            }
            cb::DISCONNECT => {
                bot.online.store(false, Ordering::SeqCst);
                *lock(&bot.error) = Some(format!(
                    "disconnected: {}",
                    String::from_utf8_lossy(&body)
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect::<String>()
                ));
                return;
            }
            _ => Ok(()),
        };
        if sent.is_err() {
            bot.online.store(false, Ordering::SeqCst);
            return;
        }
    }
}

/// Play writes and the configuration acknowledgement share the writer
/// lock. Count a tick only at a successful write, including scripted packets.
fn send_play(bot: &Bot, writer: &Mutex<ConnWriter>, body: &[u8], fixture: bool) -> bool {
    let mut writer = lock(writer);
    if bot.configuring.load(Ordering::SeqCst) {
        return true;
    }
    if let Err(e) = writer.send(body) {
        if fixture {
            *lock(&bot.error) = Some(format!("writing play packet: {e}"));
        }
        return false;
    }
    if fixture && Reader::new(body).varint().ok() == Some(ids::play::serverbound::CLIENT_TICK_END) {
        bot.fixture_tick.fetch_add(1, Ordering::Relaxed);
    }
    true
}

/// A bot's `--reconnect` event line.
fn event(o: &Options, what: &str, index: usize) {
    if o.reconnect {
        let unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        println!(
            "{}",
            json!({ "event": what, "bot": index, "unix_ms": unix_ms })
        );
    }
}

/// With `--reconnect`, a `ready` or `lost` line each time that changes.
fn say_ready(o: &Options, bot: &Bot, index: usize, ready: bool) {
    if bot.said_ready.swap(ready, Ordering::Relaxed) != ready {
        event(o, if ready { "ready" } else { "lost" }, index);
    }
}

/// One bot's run: one connection, or with `--reconnect` one after another until `until`.
fn run_bot(
    o: Arc<Options>,
    index: usize,
    behaviour: Behaviour,
    bots: Arc<HashSet<u128>>,
    bot: Arc<Bot>,
    until: Arc<Mutex<Option<Instant>>>,
) {
    loop {
        run_session(
            o.clone(),
            index,
            behaviour,
            bots.clone(),
            bot.clone(),
            until.clone(),
        );
        let over =
            STOPPED.load(Ordering::SeqCst) || lock(&until).is_some_and(|u| Instant::now() >= u);
        if !o.reconnect || over {
            return;
        }
        say_ready(&o, &bot, index, false);
        bot.forget_level();
        bot.configuring.store(false, Ordering::SeqCst);
        // A player's next try; the server is down for seconds.
        thread::sleep(Duration::from_millis(100));
        *lock(&bot.error) = None;
    }
}

/// One connection: join, then move every 50 ms until `until` or until it is lost.
fn run_session(
    o: Arc<Options>,
    index: usize,
    behaviour: Behaviour,
    bots: Arc<HashSet<u128>>,
    bot: Arc<Bot>,
    until: Arc<Mutex<Option<Instant>>>,
) {
    let name = format!("{}{}", o.name, index + o.first_index);
    let asked = Instant::now();
    let connection = match join(&o, &name, &bot.far, bot.chunk_cache.as_ref()) {
        Ok(c) => c,
        Err(e) => {
            *lock(&bot.error) = Some(e);
            return;
        }
    };
    let (reader, writer) = connection.split();
    lock(&bot.counters).push(reader.counters.clone());
    let writer = Arc::new(Mutex::new(writer));
    *lock(&bot.target) = o
        .attack
        .iter()
        .flat_map(|names| names.split(','))
        .map(|name| (target_uuid(name), None))
        .collect();
    bot.no_respawn.store(o.no_respawn, Ordering::Relaxed);
    let fixture = index == 0 && o.sealed_capture.is_some();
    let capture = if index != 0 {
        None
    } else if let Some(path) = &o.sealed_capture {
        match horizon_protocol::fixture::Transcript::create(path, 1) {
            Ok(log) => Some(Recording::Fixture(log)),
            Err(e) => {
                *lock(&bot.error) = Some(format!("creating fixture: {e}"));
                return;
            }
        }
    } else {
        o.capture
            .as_deref()
            .and_then(Capture::create)
            .map(Recording::Replay)
    };
    bot.online.store(true, Ordering::SeqCst);
    let reading = {
        let (writer, bot) = (writer.clone(), bot.clone());
        let track = behaviour == Behaviour::Fight;
        let ack_rate = o.ack_rate;
        let brand = o.brand.clone();
        thread::spawn(move || read(reader, writer, bot, track, ack_rate, capture, brand))
    };
    use ids::play::serverbound as sb;
    // Wait for the spawn position. The walk centres on it, until a teleport moves the bot far (`re_anchor`).
    let mut spawn = loop {
        if let Some(at) = *lock(&bot.teleport) {
            break at;
        }
        if !bot.online.load(Ordering::SeqCst) || asked.elapsed() > Duration::from_secs(60) {
            if lock(&bot.error).is_none() {
                *lock(&bot.error) = Some("no spawn position within 60 s".into());
            }
            bot.online.store(false, Ordering::SeqCst);
            lock(&writer).shutdown();
            if o.reconnect {
                let _ = reading.join();
            }
            return;
        }
        thread::sleep(Duration::from_millis(20));
    };
    bot.joined_after_ms
        .store(asked.elapsed().as_millis() as u64, Ordering::SeqCst);
    if index == 0 {
        // Where the bots gather, for a client that comes to watch them (tools/perf_bench.py --server-bots).
        println!("{}", json!({ "spawn": spawn }));
    }
    let send = |body: Vec<u8>| send_play(&bot, &writer, &body, fixture);
    if !o.no_loaded {
        send(raw(sb::PLAYER_LOADED, |_| {}));
    }
    bot.deaf.store(o.no_read, Ordering::Relaxed);
    // What the costly floods need in hand (creative: the server takes the bot's word for it).
    let tool = match behaviour {
        Behaviour::FloodUse => Some(Stack::new(STONE, 64)),
        Behaviour::FloodBook => Some(Stack::new(WRITABLE_BOOK, 1)),
        _ => None,
    };
    for &(slot, item, count) in &o.give {
        send(
            play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot,
                item: Some(Stack::new(item, count)),
            })
            .encode(),
        );
    }
    if tool.is_some() {
        send(
            play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot: 36,
                item: tool,
            })
            .encode(),
        );
        send(play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 0 }).encode());
    }
    let mut sequence = 0;
    let mut rounds = 0;
    let mut clicker = Clicker::new(o.clicks, o.click_jitter);
    let mut random = Random(o.seed ^ (index as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
    let mut survival = o
        .survive_at
        .filter(|_| behaviour == Behaviour::Survive)
        .map(|base| survive::Survival::new(base, index, &mut random));
    let mut pos = spawn;
    // Fight bots stay at their spawn height; the others climb to fly above the terrain.
    let cruise = if matches!(behaviour, Behaviour::Fight | Behaviour::Roam) {
        spawn[1]
    } else {
        spawn[1] + o.height
    };
    let mut since_attack = ATTACK_COOLDOWN_TICKS;
    let mut crits = Crits::default();
    let mut builder = (behaviour == Behaviour::Build)
        .then(|| build::Builder::new(o.build, o.seed, index, o.bots, &name));
    let heading = random.unit() * std::f64::consts::TAU;
    let mut explored = 0.0_f64;
    let mut target = pos;
    let mut home = spawn;
    let (mut hotbar_deadline, mut hotbar_step) = (None, 0usize);
    let mut next = Instant::now();
    let (joined, mut tick) = (Instant::now(), 0u64);
    loop {
        if lock(&until).is_some_and(|u| Instant::now() >= u) || !bot.online.load(Ordering::SeqCst) {
            break;
        }
        // A teleport from the server wins over where the bot thought it was. One that moved it far makes where
        // it landed the walk's centre, and its target, so the bot walks around there.
        if let Some(at) = lock(&bot.teleport).take() {
            if bot.relogged.swap(false, Ordering::SeqCst) {
                if !o.no_loaded {
                    send(raw(sb::PLAYER_LOADED, |_| {}));
                }
                spawn = at;
                target = at;
            }
            // A roam bot walks about wherever it was put last (a respawn is far from where it died).
            // A roam bot that was pulled back (a wall in its way) picks another goal: the same one would
            // push it into the same wall every tick.
            if behaviour == Behaviour::Roam {
                if distance(at, pos) > 32.0 {
                    home = at;
                }
                target = at;
            }
            pos = at;
            if let Some(moved) = lock(&bot.moved).take() {
                spawn = moved;
                target = moved;
            }
        }
        let here = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
        // Every second, and with `--reconnect` every tick until the view is there: the time it took counts.
        // The reader clears `ready` on a respawn or a reconfiguration.
        say_ready(&o, &bot, index, bot.ready.load(Ordering::Relaxed));
        if tick % 20 == 0 || o.reconnect && !bot.ready.load(Ordering::Relaxed) {
            let reach = i32::from(o.view_distance).max(2) - 1;
            let complete = bot.view_loaded(here, reach) && !bot.configuring.load(Ordering::SeqCst);
            bot.ready.store(complete, Ordering::Relaxed);
            say_ready(&o, &bot, index, complete);
        }
        // The abusive client doesn't wait for its chunk, as a real client must.
        let mut survival_move = false;
        if bot.configuring.load(Ordering::SeqCst) {
            // In configuration again: `send` drops what this tick would write, so nothing here may
            // advance as if it had been written (the position, the explored distance, an attack).
            // The movement send at the tick's end still goes through `send`, which drops it and
            // reports it written, so the bot is not marked offline for a pause.
        } else if let Some(survival) = &mut survival {
            if lock(&bot.held).contains(&here) {
                survival_move =
                    survival.tick(&mut pos, &mut lock(bot.survival.as_ref().unwrap()), &send);
            }
        } else if behaviour == Behaviour::Hotbar {
            // Server time packets pace requests even during slow startup ticks.
            if let Some(time) = *lock(&bot.server_time) {
                let deadline = hotbar_deadline.get_or_insert(time + 40);
                if time >= *deadline {
                    *deadline = time + 20;
                    if hotbar_step == 3 {
                        bot.explore_complete.store(true, Ordering::Relaxed);
                        break;
                    }
                    let slot = [3, 7, 3][hotbar_step];
                    send(play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot }).encode());
                    hotbar_step += 1;
                }
            }
        } else if behaviour == Behaviour::Stand {
            // Where the server put it, on the ground.
        } else if behaviour == Behaviour::FloodMove {
            // The last of these moves goes out below, with the tick's end.
            pos[1] = cruise;
            for _ in 1..o.flood.max(1) {
                let angle = random.unit() * std::f64::consts::TAU;
                let reach = 64.0 + random.unit() * 192.0;
                pos[0] += angle.cos() * reach;
                pos[2] += angle.sin() * reach;
                send(
                    play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                        flags: 0,
                    })
                    .encode(),
                );
            }
            let angle = random.unit() * std::f64::consts::TAU;
            pos[0] += angle.cos() * 128.0;
            pos[2] += angle.sin() * 128.0;
        } else if behaviour == Behaviour::FloodChunks {
            // Up to cruising height first, then just under the server's 10 blocks a tick:
            // every tick asks for new chunks.
            if pos[1] < cruise {
                pos[1] = (pos[1] + 0.5).min(cruise);
            } else {
                pos[0] += heading.cos() * 9.9;
                pos[2] += heading.sin() * 9.9;
            }
        } else if !lock(&bot.held).contains(&here) {
            bot.waited.fetch_add(1, Ordering::Relaxed);
        } else if pos[1] < cruise {
            pos[1] = (pos[1] + 0.5).min(cruise);
        } else {
            match behaviour {
                Behaviour::Idle | Behaviour::Stand | Behaviour::Hotbar | Behaviour::Survive => {}
                Behaviour::Scatter => {
                    let goal = [
                        spawn[0] + ((index % 13) as f64 - 6.0) * 320.0,
                        spawn[2] + ((index / 13) as f64 - 6.0) * 320.0,
                    ];
                    let (dx, dz) = (goal[0] - pos[0], goal[1] - pos[2]);
                    let left = dx.hypot(dz);
                    if left > 1.0 {
                        let step = (o.explore_speed / 20.0).min(left);
                        pos[0] += dx / left * step;
                        pos[2] += dz / left * step;
                    }
                }
                Behaviour::Build => {
                    if let Some(builder) = &mut builder {
                        for body in builder.tick(&mut pos, spawn, cruise, &mut sequence, &bot.build)
                        {
                            send(body);
                        }
                    }
                }
                Behaviour::Walk => walk_step(&mut pos, &mut target, spawn, cruise, &mut random),
                Behaviour::Roam => {
                    // On the ground the server chose: the height it gave, which a step leaves alone.
                    let height = pos[1];
                    walk_step(&mut pos, &mut target, home, height, &mut random);
                }
                Behaviour::Fight => {
                    let near = lock(&bot.entities).nearest(pos, o.pvp, &bots);
                    if let Some(near) = near {
                        let hit = if o.crits {
                            crits.tick(&mut pos, near, &mut since_attack)
                        } else {
                            fight_tick(&mut pos, near, &mut since_attack, ATTACK_COOLDOWN_TICKS)
                        };
                        if let Some(victim) = hit {
                            // The client sends the attack, then swings the arm.
                            let sent = send(
                                play::Serverbound::Attack(play::Attack { id: victim }).encode(),
                            ) && send(play::Serverbound::Punch(Empty).encode());
                            if sent {
                                bot.attacks.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    } else {
                        since_attack = since_attack.saturating_add(1);
                        walk_step(&mut pos, &mut target, spawn, cruise, &mut random);
                    }
                }
                Behaviour::FloodMove
                | Behaviour::FloodChunks
                | Behaviour::FloodUse
                | Behaviour::FloodClick
                | Behaviour::FloodSuggest
                | Behaviour::FloodBook
                | Behaviour::FloodSign
                | Behaviour::FloodRecipe => {}
                Behaviour::FloodPackets => {
                    for i in 0..o.flood {
                        send(
                            play::Serverbound::MovePlayerRot(play::MovePlayerRot {
                                yaw: (i % 360) as f32,
                                pitch: 0.0,
                                flags: 0,
                            })
                            .encode(),
                        );
                    }
                }
                Behaviour::FloodAcks | Behaviour::Explore => {
                    if behaviour == Behaviour::FloodAcks {
                        for _ in 0..o.flood {
                            send(
                                play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                                    chunks_per_tick: 64.0,
                                })
                                .encode(),
                            );
                        }
                    }
                    // Flying in creative, by default about 22 blocks a second, which keeps new
                    // chunks coming as fast as the server sends them.
                    let step = (o.explore_speed / 20.0).min(o.explore_distance - explored);
                    pos[0] += heading.cos() * step;
                    pos[2] += heading.sin() * step;
                    explored += step;
                    bot.explore_complete
                        .store(explored >= o.explore_distance, Ordering::Relaxed);
                }
            }
        }
        if let Some((at, slot, button, input)) = o.click {
            // Ticks of 50 ms: the block 3 s after joining, the click a second later.
            if tick == 60 {
                sequence += 1;
                send(
                    play::Serverbound::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: at,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    })
                    .encode(),
                );
            } else if tick == 80 {
                // The first window a player opens is 1.
                send(
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: 1,
                        state: 0,
                        slot,
                        button,
                        input,
                        changed: Vec::new(),
                        carried: None,
                    })
                    .encode(),
                );
            }
        }
        for (at, command) in &o.run {
            if *at == tick {
                send(
                    play::Serverbound::ChatCommand(play::ChatCommand {
                        command: command.clone(),
                    })
                    .encode(),
                );
            }
        }
        for (at, id, body) in &o.raw {
            if *at == tick {
                send(raw(*id, |w| w.bytes(body)));
            }
        }
        // The costly floods go out wherever the bot is, chunks or not (--no-read gets none).
        for i in 0..o.flood {
            sequence += 1;
            if let Some(body) = costly(behaviour, i, sequence, pos, &mut random) {
                send(body);
            }
        }
        if o.chat_every > 0 && tick % o.chat_every == index as u64 % o.chat_every {
            // An unsigned line: the server needs no profile key for it, and a last-seen update of nothing.
            send(
                play::Serverbound::Chat(play::Chat {
                    message: format!("bot {index} says {tick}"),
                    timestamp: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as i64),
                    salt: 0,
                    signature: None,
                    last_seen: play::LastSeenUpdate {
                        offset: 0,
                        acknowledged: [0; 3],
                        checksum: 0,
                    },
                })
                .encode(),
            );
        }
        if joined.elapsed().as_secs_f64() >= o.attack_after
            && tick % 10 == 0
            && rounds < o.attack_rounds
            && !bot.configuring.load(Ordering::SeqCst)
        {
            let targets: Vec<i32> = lock(&bot.target).iter().filter_map(|t| t.1).collect();
            // A round counts once a target is known.
            rounds += u32::from(!targets.is_empty());
            for id in targets {
                send(play::Serverbound::Attack(play::Attack { id }).encode());
                // Minecraft.startAttack swings right after the attack.
                if !o.no_swing {
                    send(play::Serverbound::Punch(Empty).encode());
                }
                bot.attacks.fetch_add(1, Ordering::Relaxed);
            }
        }
        if !bot.configuring.load(Ordering::SeqCst) {
            for _ in 0..clicker.tick(&mut random) {
                send(play::Serverbound::Punch(Empty).encode());
            }
        }
        tick += 1;
        if o.far > 0 && joined.elapsed().as_secs_f64() >= o.far_after {
            let dump =
                (o.far_dump.as_ref()).map(|dir| PathBuf::from(dir).join(format!("{name}.tiles")));
            bot.far
                .start(pos, i32::from(o.view_distance), o.far, o.far_inflight, dump);
            if o.far_follow {
                bot.far.follow(pos);
            }
            for data in bot.far.requests() {
                send(
                    play::Serverbound::CustomPayload(configuration::CustomPayload {
                        channel: far::CHANNEL.into(),
                        data,
                    })
                    .encode(),
                );
            }
        }
        *lock(&bot.sent) = Some(pos);
        let ok = send(
            play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
                // Fight bots stand on the ground (but in a --crits jump); the others fly.
                flags: u8::from(
                    (matches!(
                        behaviour,
                        Behaviour::Fight | Behaviour::Stand | Behaviour::Roam | Behaviour::Survive
                    ) && !crits.airborne())
                        || o.ground,
                ),
            })
            .encode(),
        ) && send(raw(sb::CLIENT_TICK_END, |_| {}));
        if ok && survival_move {
            lock(bot.survival.as_ref().unwrap()).counts.sent[survive::Action::Move as usize] += 1;
        }
        if !ok {
            bot.online.store(false, Ordering::SeqCst);
            break;
        }
        next += Duration::from_secs_f64(0.05 / o.timer);
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else if now - next > Duration::from_secs(1) {
            next = now;
        }
    }
    // A single transition races the reader's swap: an earlier peer EOF
    // fails, an EOF after this stop seals a complete fixture.
    bot.online.store(false, Ordering::SeqCst);
    lock(&writer).shutdown();
    // A reader left running would take the next connection's bot offline.
    if (fixture || o.reconnect) && reading.join().is_err() {
        *lock(&bot.error) = Some("fixture reader panicked".into());
    }
}

/// Clicks at the air (--clicks): the time between two of them is `period` ticks, spread by `jitter` of it.
struct Clicker {
    period: f64,
    jitter: f64,
    /// Ticks until the next click.
    next: f64,
}

impl Clicker {
    fn new(per_second: f64, jitter: f64) -> Self {
        // No rate, no click: the next one never comes.
        let period = if per_second > 0.0 {
            20.0 / per_second
        } else {
            f64::INFINITY
        };
        Self {
            period,
            jitter,
            next: period,
        }
    }

    /// The clicks of the next client tick.
    fn tick(&mut self, random: &mut Random) -> u32 {
        self.next -= 1.0;
        let mut clicks = 0;
        while self.next < 0.0 {
            // The sum of twelve even draws is close to a normal one, of deviation 1 round 6.
            let spread = (0..12).map(|_| random.unit()).sum::<f64>() - 6.0;
            self.next += (self.period * (1.0 + self.jitter * spread)).max(0.1);
            clicks += 1;
        }
        clicks
    }
}

/// A SetHealth of 0 (or less) is a death: vanilla's client shows the death screen and a player respawns from it.
fn wants_respawn(health: f32) -> bool {
    health <= 0.0
}

/// A `stop` line arrived on standard input (--stdin-stop).
static STOPPED: AtomicBool = AtomicBool::new(false);

fn behaviour_of(mode: &str, index: usize) -> Behaviour {
    match mode {
        "idle" => Behaviour::Idle,
        "stand" => Behaviour::Stand,
        "hotbar" => Behaviour::Hotbar,
        "walk" => Behaviour::Walk,
        "explore" => Behaviour::Explore,
        "scatter" => Behaviour::Scatter,
        "roam" => Behaviour::Roam,
        "fight" => Behaviour::Fight,
        "build" => Behaviour::Build,
        "survive" => Behaviour::Survive,
        "flood-move" => Behaviour::FloodMove,
        "flood-acks" => Behaviour::FloodAcks,
        "flood-packets" => Behaviour::FloodPackets,
        "flood-chunks" => Behaviour::FloodChunks,
        "flood-use" => Behaviour::FloodUse,
        "flood-click" => Behaviour::FloodClick,
        "flood-suggest" => Behaviour::FloodSuggest,
        "flood-book" => Behaviour::FloodBook,
        "flood-sign" => Behaviour::FloodSign,
        "flood-recipe" => Behaviour::FloodRecipe,
        // mixed: of every five bots, three walk, one explores, one stands.
        _ => match index % 5 {
            0 | 2 | 4 => Behaviour::Walk,
            1 => Behaviour::Explore,
            _ => Behaviour::Idle,
        },
    }
}

fn main() {
    let o = match options(std::env::args().skip(1)) {
        Ok(o) => Arc::new(o),
        Err(e) => {
            eprintln!("horizon-bots: {e}");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let until: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let bots: Vec<Arc<Bot>> = (0..o.bots)
        .map(|i| {
            Arc::new(Bot {
                survival: (o.behaviour == "survive").then(Default::default),
                chunk_cache: o.chunk_cache.as_ref().and_then(|dir| {
                    chunks::Cache::new(dir.join(i.to_string()))
                        .map_err(|e| eprintln!("--chunk-cache: {e}"))
                        .ok()
                }),
                ..Bot::default()
            })
        })
        .collect();
    // The uuids of all bots, so that `--pvp false` leaves them alone.
    let bot_uuids: Arc<HashSet<u128>> = Arc::new(
        (0..o.bots)
            .map(|i| offline_uuid(&format!("{}{}", o.name, i + o.first_index)))
            .collect(),
    );
    let launcher = {
        let (o, bots, until) = (o.clone(), bots.clone(), until.clone());
        let bot_uuids = bot_uuids.clone();
        thread::spawn(move || {
            let mut handles = Vec::new();
            for (i, bot) in bots.iter().enumerate() {
                let (o2, bot, until) = (o.clone(), bot.clone(), until.clone());
                let (behaviour, uuids) = (behaviour_of(&o.behaviour, i), bot_uuids.clone());
                handles.push(thread::spawn(move || {
                    run_bot(o2, i, behaviour, uuids, bot, until);
                }));
                thread::sleep(Duration::from_secs_f64(o.join_every));
            }
            handles
        })
    };
    if o.stdin_stop {
        let until = until.clone();
        thread::spawn(move || {
            for line in std::io::stdin().lines() {
                if line.is_ok_and(|l| l.trim() == "stop") {
                    *lock(&until) = Some(Instant::now());
                    // The main loop sets the end once the first bot is in; keep it from moving this one.
                    STOPPED.store(true, Ordering::SeqCst);
                    return;
                }
            }
        });
    }
    // The run lasts --seconds after the first bot is in.
    let mut previous_chunks = 0;
    let mut first = None;
    loop {
        thread::sleep(Duration::from_secs(1));
        let online = bots
            .iter()
            .filter(|b| b.online.load(Ordering::SeqCst))
            .count();
        let chunks: u64 = bots.iter().map(|b| b.chunks.load(Ordering::Relaxed)).sum();
        let total = |f: fn(&Bot) -> &AtomicU64| -> u64 {
            bots.iter().map(|b| f(b).load(Ordering::Relaxed)).sum()
        };
        let failed = bots.iter().filter(|b| lock(&b.error).is_some()).count();
        if first.is_none() && online > 0 {
            first = Some(Instant::now());
            if !STOPPED.load(Ordering::SeqCst) {
                *lock(&until) = Some(Instant::now() + Duration::from_secs(o.seconds));
            }
        }
        let far_done = bots.iter().filter(|b| b.far.is_finished()).count();
        println!(
            "{}",
            json!({
                "t": start.elapsed().as_secs(),
                "online": online,
                "failed": failed,
                "chunks": chunks,
                "chunks_per_second": chunks - previous_chunks,
                "unique": total(|b| &b.unique),
                "forgotten": total(|b| &b.forgotten),
                "resent": total(|b| &b.resent),
                "pulled_back": total(|b| &b.pulled_back),
                "waited_ticks": total(|b| &b.waited),
                "attacks": total(|b| &b.attacks),
                "block_changes": total(|b| &b.build.block_changes),
                // Bots whose far plan is done: every tile asked for and answered.
                // Bots that hold their whole view (the chunks round them out to the view distance less one).
                "ready": bots.iter().filter(|b| b.ready.load(Ordering::Relaxed)).count(),
                "far_done": far_done,
            })
        );
        previous_chunks = chunks;
        let far_over = o.far_exit && o.far > 0 && far_done == o.bots;
        let over = far_over || lock(&until).is_some_and(|u| Instant::now() >= u);
        // With `--reconnect` every bot is lost for a moment at a restart.
        let all_failed = failed == o.bots && !o.reconnect;
        if over || all_failed || (first.is_none() && start.elapsed() > Duration::from_secs(120)) {
            *lock(&until) = Some(Instant::now());
            break;
        }
    }
    for handle in launcher.join().unwrap_or_default() {
        let _ = handle.join();
    }
    let survival = (o.behaviour == "survive").then(|| {
        let mut total = survive::Counts::default();
        for bot in &bots {
            if let Some(state) = &bot.survival {
                total.add(&lock(state).counts);
            }
        }
        total.report()
    });
    let mut summary = json!({
        "server": address_text(&o.host, o.port),
        "bots": o.bots,
        "behaviour": o.behaviour,
        "seed": o.seed,
        "explore_speed": o.explore_speed,
        "ack_mode": o.ack_rate.map_or("vanilla", |_| "64"),
        "pvp": o.pvp,
        "view_distance": o.view_distance,
        "seconds": o.seconds,
        "joined": bots.iter().filter(|b| b.joined_after_ms.load(Ordering::SeqCst) > 0).count(),
        "chunks": bots.iter().map(|b| b.chunks.load(Ordering::Relaxed)).sum::<u64>(),
        "resent": bots.iter().map(|b| b.resent.load(Ordering::Relaxed)).sum::<u64>(),
        "pulled_back": bots.iter().map(|b| b.pulled_back.load(Ordering::Relaxed)).sum::<u64>(),
        "pulls": pulls::total(bots.iter().map(|b| &b.pulls)),
        "waited_ticks": bots.iter().map(|b| b.waited.load(Ordering::Relaxed)).sum::<u64>(),
        "attacks": bots.iter().map(|b| b.attacks.load(Ordering::Relaxed)).sum::<u64>(),
        "respawns": bots.iter().map(|b| b.respawns.load(Ordering::Relaxed)).sum::<u64>(),
        "block_changes": bots.iter().map(|b| b.build.block_changes.load(Ordering::Relaxed)).sum::<u64>(),
        "chests_opened": bots.iter().map(|b| b.build.chests_opened.load(Ordering::Relaxed)).sum::<u64>(),
        "chat_lines": bots.iter().map(|b| b.build.chat_lines.load(Ordering::Relaxed)).sum::<u64>(),
        "msgs": bots.iter().map(|b| b.build.msgs.load(Ordering::Relaxed)).sum::<u64>(),
        "bytes_in": bots.iter().map(|b| b.bytes_in()).sum::<u64>(),
        "bytes_out": bots.iter().map(|b| b.bytes_out()).sum::<u64>(),
        "join_time": join_summary(
            bots.iter()
                .map(|b| b.joined_after_ms.load(Ordering::SeqCst))
                .filter(|&ms| ms > 0)
                .collect(),
        ),
        "per_bot": bots.iter().enumerate().map(|(i, b)| json!({
            "name": format!("{}{}", o.name, i + o.first_index),
            "behaviour": behaviour_of(&o.behaviour, i).name(),
            "joined_after_ms": b.joined_after_ms.load(Ordering::SeqCst),
            "bytes_in": b.bytes_in(),
            "bytes_out": b.bytes_out(),
            "chunks": b.chunks.load(Ordering::Relaxed),
            "referenced": b.referenced.load(Ordering::Relaxed),
            "unique_chunks": b.unique.load(Ordering::Relaxed),
            "resent": b.resent.load(Ordering::Relaxed),
            "forgotten": b.forgotten.load(Ordering::Relaxed),
            "pulled_back": b.pulled_back.load(Ordering::Relaxed),
            "pulls": pulls::report(&b.pulls),
            "waited_ticks": b.waited.load(Ordering::Relaxed),
            "explore_complete": b.explore_complete.load(Ordering::Relaxed),
            "error": *lock(&b.error),
            "attacks": b.attacks.load(Ordering::Relaxed),
            "respawns": b.respawns.load(Ordering::Relaxed),
            "ready": b.ready.load(Ordering::Relaxed),
            "block_changes": b.build.block_changes.load(Ordering::Relaxed),
            "health": *lock(&b.health),
            "far": (o.far > 0).then(|| b.far.report()),
        })).collect::<Vec<_>>(),
    });
    bots.iter()
        .filter_map(|b| b.chunk_cache.as_ref())
        .for_each(chunks::Cache::flush);
    if let Some(survival) = survival {
        summary["survival"] = survival;
    }
    if o.report.as_deref() == Some("-") {
        println!("{summary:#}");
    } else if let Some(path) = &o.report
        && let Err(e) = std::fs::write(path, format!("{summary:#}\n"))
    {
        eprintln!("horizon-bots: {path}: {e}");
    }
    let errors: Vec<String> = bots
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            b.error
                .lock()
                .unwrap()
                .clone()
                .map(|e| format!("{}{i}: {e}", o.name))
        })
        .collect();
    for e in errors.iter().take(10) {
        eprintln!("horizon-bots: {e}");
    }
    std::process::exit(if errors.is_empty() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_takes_a_name_ipv4_or_ipv6_address_with_or_without_a_port() {
        for (given, host, port) in [
            ("127.0.0.1:25570", "127.0.0.1", 25570),
            ("localhost", "localhost", 25565),
            ("[::1]:25570", "::1", 25570),
            ("[::1]", "::1", 25565),
            ("::1", "::1", 25565),
            ("::1:25570", "::1", 25570),
            ("::1:2557", "::1:2557", 25565),
        ] {
            let o = options(["--server", given].map(str::to_owned).into_iter())
                .unwrap_or_else(|e| panic!("{given}: {e}"));
            assert_eq!((o.host.as_str(), o.port), (host, port), "{given}");
            // The report's address is one `--server` takes back.
            let text = address_text(host, port);
            assert_eq!(server_address(&text), Some((o.host, o.port)), "{text}");
        }
        for bad in ["localhost:x", "[::1", "localhost:70000", ""] {
            assert!(
                options(["--server", bad].map(str::to_owned).into_iter()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn times_and_speeds_a_run_cannot_use_are_refused() {
        let one = |flag: &str, value: &str| {
            options([flag, value].map(str::to_owned).into_iter())
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        for (flag, bad) in [
            ("--join-every", "-1"),
            ("--join-every", "NaN"),
            ("--join-every", "inf"),
            ("--join-every", "1e300"),
            ("--seconds", "18446744073709551615"),
            ("--explore-speed", "NaN"),
            ("--explore-speed", "-22"),
            ("--explore-speed", "0"),
            ("--explore-speed", "inf"),
            ("--view-distance", "-5"),
            ("--view-distance", "1"),
            ("--view-distance", "128"),
            ("--attack-after", "NaN"),
            ("--far-after", "-1"),
            ("--clicks", "-12"),
            ("--clicks", "inf"),
            ("--click-jitter", "NaN"),
            ("--height", "NaN"),
        ] {
            let error = one(flag, bad).expect_err(&format!("{flag} {bad}"));
            assert!(error.contains(flag) && error.contains(bad), "{error}");
        }
        for (flag, good) in [
            ("--join-every", "0"),
            ("--join-every", "0.08"),
            ("--seconds", "0"),
            ("--seconds", "31536000"),
            ("--explore-speed", "0.5"),
            ("--explore-speed", "200"),
            ("--view-distance", "2"),
            ("--view-distance", "127"),
            ("--attack-after", "0"),
            ("--far-after", "1.5"),
            ("--clicks", "0"),
            ("--click-jitter", "0.15"),
            ("--height", "-3.5"),
        ] {
            one(flag, good).unwrap_or_else(|e| panic!("{flag} {good}: {e}"));
        }
    }

    #[test]
    fn a_reconnecting_bot_dials_again_after_the_server_drops_it() {
        use std::net::TcpListener;

        for (extra, again) in [(None, false), (Some("--reconnect"), true)] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            server.set_nonblocking(true).unwrap();
            let address = server.local_addr().unwrap().to_string();
            let args = ["--server".to_owned(), address];
            let o = options(args.into_iter().chain(extra.map(str::to_owned))).unwrap();
            let until = Arc::new(Mutex::new(Some(Instant::now() + Duration::from_secs(2))));
            let bot = thread::spawn(move || {
                let bot = Arc::new(Bot::default());
                run_bot(Arc::new(o), 0, Behaviour::Idle, Arc::default(), bot, until)
            });
            let mut dials = 0;
            while !bot.is_finished() {
                match server.accept() {
                    Ok(_) => dials += 1,
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
            bot.join().unwrap();
            assert_eq!(dials > 1, again, "{dials} connections with {extra:?}");
        }
    }

    #[test]
    fn a_roaming_bot_checks_the_sent_view_even_while_predicting_a_step_across_its_edge() {
        let bot = Bot::default();
        *lock(&bot.cache_center) = Some((-2, 3));
        lock(&bot.held).extend((-3..=-1).flat_map(|x| (2..=4).map(move |z| (x, z))));
        assert!(bot.view_loaded((-1, 3), 1));
        assert!(!bot.view_loaded((0, 3), 1));
        lock(&bot.held).remove(&(-3, 4));
        assert!(!bot.view_loaded((-1, 3), 1));
    }

    use play::{
        AddEntity, Clientbound, MoveEntity, MoveEntityPos, RemoveEntities, SetEntityData, VecDelta,
    };

    #[test]
    fn horizon_bot_answers_only_a_marked_query_with_an_empty_offer() {
        use horizon_protocol::payload_negotiation::CHANNEL;
        let mut payload = configuration::CustomPayload {
            channel: CHANNEL.into(),
            data: vec![0, 1],
        };
        let answer = raw_protocol_answer(Some("horizon"), &payload)
            .unwrap()
            .unwrap();
        assert_eq!(answer.channel, CHANNEL);
        assert_eq!(answer.data, [1, 1, 0]);
        for brand in [None, Some("vanilla")] {
            assert!(raw_protocol_answer(brand, &payload).unwrap().is_none());
        }
        payload.data = vec![1, 1, 0];
        assert!(
            raw_protocol_answer(Some("horizon"), &payload)
                .unwrap()
                .is_none()
        );
        payload.data = vec![0, 2];
        assert!(raw_protocol_answer(Some("horizon"), &payload).is_err());
        payload.channel = "other:plugin".into();
        assert!(
            raw_protocol_answer(Some("horizon"), &payload)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn fixture_ticks_follow_written_play_packets() {
        use horizon_protocol::connection::Pipe;
        use ids::play::serverbound as sb;
        let (client, server) = Pipe::pair();
        let writer = Mutex::new(Connection::local(client).writer);
        let mut server = Connection::local(server);
        let bot = Bot::default();
        let tick = raw(sb::CLIENT_TICK_END, |_| {});
        let loaded = raw(sb::PLAYER_LOADED, |_| {});
        assert!(send_play(&bot, &writer, &tick, true));
        bot.configuring.store(true, Ordering::SeqCst);
        assert!(send_play(&bot, &writer, &tick, true));
        bot.configuring.store(false, Ordering::SeqCst);
        assert!(send_play(&bot, &writer, &loaded, true));
        assert_eq!(server.recv().unwrap().0, sb::CLIENT_TICK_END);
        assert_eq!(server.recv().unwrap().0, sb::PLAYER_LOADED);
        assert_eq!(bot.fixture_tick.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn only_a_clean_local_stop_seals_the_fixture() {
        use horizon_protocol::{connection::Pipe, fixture::Transcript};
        let path = std::env::temp_dir().join(format!("bot-stop-{}.jsonl", std::process::id()));
        for (local_stop, write_fails) in [(true, false), (false, false), (true, true)] {
            let (client, server) = Pipe::pair();
            let (reader, writer) = Connection::local(client).split();
            let writer = Arc::new(Mutex::new(writer));
            let bot = Arc::new(Bot::default());
            bot.online.store(true, Ordering::SeqCst);
            let log = Transcript::create(&path, 1).unwrap();
            server.shutdown();
            if write_fails {
                let tick = raw(ids::play::serverbound::CLIENT_TICK_END, |_| {});
                assert!(!send_play(&bot, &writer, &tick, true));
                assert_eq!(bot.fixture_tick.load(Ordering::Relaxed), 0);
            }
            // Deliver the EOF on either side of the stop transition.
            if local_stop {
                bot.online.store(false, Ordering::SeqCst);
            }
            read(
                reader,
                writer,
                bot.clone(),
                false,
                None,
                Some(Recording::Fixture(log)),
                None,
            );
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let sealed = text.lines().any(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["complete"] == true
            });
            assert_eq!(sealed, local_stop && !write_fails);
            assert_eq!(lock(&bot.error).is_none(), sealed);
        }
    }

    fn local_reader(
        bot: Arc<Bot>,
        ack_rate: Option<f32>,
        brand: Option<String>,
    ) -> (Connection, thread::JoinHandle<()>) {
        use horizon_protocol::connection::Pipe;
        let (client, server) = Pipe::pair();
        let (reader, writer) = Connection::local(client).split();
        let server = Connection::local(server);
        server
            .reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        bot.online.store(true, Ordering::SeqCst);
        let handle = thread::spawn(move || {
            read(
                reader,
                Arc::new(Mutex::new(writer)),
                bot,
                false,
                ack_rate,
                None,
                brand,
            )
        });
        (server, handle)
    }

    /// Exercise the production reader over framed connections. Pings are barriers
    /// so extra ACKs are observable without sleeps or timing guesses.
    fn check_chunk_acks(ack_rate: Option<f32>, brand: Option<&str>) {
        let brand = brand.map(str::to_owned);
        let as_game = brand.as_deref() == Some("horizon");
        let (mut server, handle) = local_reader(Arc::new(Bot::default()), ack_rate, brand);
        for (nonce, size) in [0, 1, 5].into_iter().enumerate() {
            server
                .send(&raw(ids::play::clientbound::CHUNK_BATCH_START, |_| {}))
                .unwrap();
            server
                .send(&raw(ids::play::clientbound::PING, |w| w.i32(nonce as i32)))
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                id,
                ids::play::serverbound::PONG,
                "batch start must not send an ACK"
            );
            assert_eq!(Reader::new(&body).i32().unwrap(), nonce as i32);
            if as_game {
                // A wait the game would not count: vanilla's clock would ask for 2.8, not 5.25.
                thread::sleep(Duration::from_millis(3));
            }
            server
                .send(&raw(ids::play::clientbound::CHUNK_BATCH_FINISHED, |w| {
                    w.varint(size)
                }))
                .unwrap();
            server
                .send(&raw(ids::play::clientbound::PING, |w| w.i32(nonce as i32)))
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(id, ids::play::serverbound::CHUNK_BATCH_RECEIVED);
            let rate = Reader::new(&body).f32().unwrap();
            if let Some(fixed) = ack_rate {
                assert_eq!(rate, fixed);
            } else if as_game {
                // By hand: each of these batches is at the calculator's lower clamp, a third of what it held.
                let want = [3.5, 5.25, 6.75][nonce];
                assert!((rate - want).abs() < 1e-4, "{rate} for {want}");
            } else if size == 0 {
                assert_eq!(rate, 3.5, "vanilla initial rate must remain the default");
            } else {
                assert!(rate.is_finite() && rate > 0.0);
            }
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                id,
                ids::play::serverbound::PONG,
                "exactly one ACK per finished batch"
            );
            assert_eq!(Reader::new(&body).i32().unwrap(), nonce as i32);
        }
        server.writer.shutdown();
        handle.join().unwrap();
    }

    #[test]
    fn fixed_64_ack_is_sent_once_per_finished_batch() {
        check_chunk_acks(Some(64.0), None);
    }

    #[test]
    fn vanilla_acks_remain_once_per_finished_batch() {
        check_chunk_acks(None, None);
    }

    /// The game's own batches ask for the same whatever the wait for their bytes was.
    #[test]
    fn a_horizon_bot_paces_batches_by_the_games_work() {
        check_chunk_acks(None, Some("horizon"));
    }

    /// A death (SetHealth 0) is answered with a respawn request (ClientCommand action 0); health above 0 is not.
    #[test]
    fn a_bot_respawns_when_its_health_reaches_zero() {
        let watched = Arc::new(Bot::default());
        let (mut server, handle) = local_reader(Arc::clone(&watched), None, None);
        let set_health = |health: f32| {
            play::Clientbound::SetHealth(play::SetHealth {
                health,
                food: 20,
                saturation: 5.0,
            })
            .encode()
        };
        let pong = |server: &mut Connection, nonce: i32| {
            server
                .send(&raw(ids::play::clientbound::PING, |w| w.i32(nonce)))
                .unwrap();
        };
        server.send(&set_health(7.0)).unwrap();
        pong(&mut server, 1);
        assert_eq!(server.recv().unwrap().0, ids::play::serverbound::PONG);
        server.send(&set_health(0.0)).unwrap();
        pong(&mut server, 2);
        let (id, body) = server.recv().unwrap();
        assert_eq!(id, ids::play::serverbound::CLIENT_COMMAND);
        assert_eq!(Reader::new(&body).varint().unwrap(), 0, "action 0: respawn");
        assert_eq!(server.recv().unwrap().0, ids::play::serverbound::PONG);
        assert_eq!(watched.respawns.load(Ordering::Relaxed), 1);
        server.writer.shutdown();
        handle.join().unwrap();
    }

    #[test]
    fn every_listed_behaviour_has_its_own_name() {
        for name in [
            "idle",
            "stand",
            "roam",
            "hotbar",
            "walk",
            "explore",
            "scatter",
            "fight",
            "flood-move",
            "flood-acks",
            "flood-packets",
            "flood-chunks",
            "flood-use",
            "flood-click",
            "flood-suggest",
            "flood-book",
            "flood-sign",
            "flood-recipe",
        ] {
            assert_eq!(behaviour_of(name, 0).name(), name, "--behaviour {name}");
        }
    }

    fn feed(entities: &mut Entities, packet: &Clientbound) {
        let bytes = packet.encode();
        let mut r = Reader::new(&bytes);
        let id = r.varint().unwrap();
        entities.update(id, &bytes[bytes.len() - r.remaining()..]);
    }

    fn add(id: i32, uuid: u128, pos: [f64; 3]) -> Clientbound {
        Clientbound::AddEntity(AddEntity {
            id,
            uuid,
            kind: 1,
            position: pos,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
    }

    fn health(id: i32, health: f32) -> Clientbound {
        Clientbound::SetEntityData(SetEntityData {
            id,
            values: vec![(HEALTH_DATA, 3, entity_data::Value::Float(health))],
        })
    }

    /// `--attack`: a UUID names that entity, anything else a player.
    #[test]
    fn attack_targets_a_uuid_or_a_player() {
        assert_eq!(target_uuid("00000000-0000-0000-0000-00000000000a"), 10);
        assert_eq!(
            target_uuid("0000000a-0000-0001-0000-000000000002"),
            0x0000000a_0000_0001_0000_000000000002
        );
        assert_eq!(target_uuid("V0"), offline_uuid("V0"));
        // A name of 32 hex digits is a name: a UUID is written with dashes.
        let name = "0123456789abcdef0123456789abcdef";
        assert_eq!(target_uuid(name), offline_uuid(name));
    }

    #[test]
    fn tracks_living_entities_only() {
        let mut e = Entities::default();
        feed(&mut e, &add(1, 10, [3.0, 64.0, 0.0]));
        feed(&mut e, &add(2, 11, [5.0, 64.0, 0.0]));
        feed(&mut e, &health(2, 20.0));
        // Entity 1 never sent a health (an item, an arrow), so it is no target.
        assert_eq!(
            e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()),
            Some((2, [5.0, 64.0, 0.0]))
        );
        feed(&mut e, &health(2, 0.0));
        assert_eq!(e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()), None);
        feed(&mut e, &health(2, 4.0));
        feed(
            &mut e,
            &Clientbound::RemoveEntities(RemoveEntities { ids: vec![2] }),
        );
        assert_eq!(e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()), None);
    }

    #[test]
    fn moves_follow_the_deltas() {
        let mut e = Entities::default();
        feed(&mut e, &add(7, 1, [0.0, 64.0, 0.0]));
        feed(&mut e, &health(7, 20.0));
        feed(
            &mut e,
            &Clientbound::MoveEntityPos(MoveEntityPos(MoveEntity {
                id: 7,
                delta: Some(VecDelta::Linear([4096, 0, -8192])),
                rotation: None,
                on_ground: true,
            })),
        );
        assert_eq!(e.0[&7].pos, [1.0, 64.0, -2.0]);
    }

    #[test]
    fn pvp_false_spares_the_bots_and_ties_go_to_the_lowest_id() {
        let mut e = Entities::default();
        feed(&mut e, &add(9, 100, [2.0, 64.0, 0.0]));
        feed(&mut e, &add(4, 101, [-2.0, 64.0, 0.0]));
        feed(&mut e, &add(5, 102, [0.0, 64.0, 6.0]));
        for id in [9, 4, 5] {
            feed(&mut e, &health(id, 20.0));
        }
        let bots = HashSet::from([100, 101]);
        let from = [0.0, 64.0, 0.0];
        assert_eq!(e.nearest(from, true, &bots).map(|t| t.0), Some(4));
        assert_eq!(e.nearest(from, false, &bots).map(|t| t.0), Some(5));
    }

    #[test]
    fn attacks_at_the_vanilla_cooldown() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [1.0, 64.0, 0.0]);
        let mut since = ATTACK_COOLDOWN_TICKS;
        let hits: Vec<u32> = (0..40)
            .filter_map(|tick| {
                fight_tick(&mut pos, target, &mut since, ATTACK_COOLDOWN_TICKS).map(|_| tick)
            })
            .collect();
        assert_eq!(hits[0], 0, "a bot in reach strikes at once");
        assert!(
            hits.windows(2)
                .all(|w| w[1] - w[0] == ATTACK_COOLDOWN_TICKS)
        );
        assert_eq!(hits.len(), 8);
    }

    #[test]
    fn walks_into_reach_before_striking() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [10.0, 64.0, 0.0]);
        let mut since = ATTACK_COOLDOWN_TICKS;
        let mut first = None;
        for tick in 0..100 {
            if fight_tick(&mut pos, target, &mut since, ATTACK_COOLDOWN_TICKS).is_some() {
                first = Some(tick);
                break;
            }
        }
        assert!(first.is_some_and(|t| t > 30));
        assert!((target.1[0] - pos[0]).abs() <= ATTACK_REACH);
        assert!(pos[0] < 10.0 - CLOSE_IN + 1e-9);
    }

    #[test]
    fn a_far_teleport_moves_the_anchor_and_a_pull_back_keeps_it() {
        // The spawn, on the ground; the bots fly 24 blocks above it.
        let spawn = [0.5, 64.0, 0.5];
        // A walking bot pulled back a couple of blocks.
        assert_eq!(
            re_anchor(spawn, [20.0, 88.0, 30.0], [18.5, 88.0, 29.0]),
            None
        );
        // An explore bot 2000 blocks out, pulled back 5: far from its anchor, not from where it is.
        assert_eq!(
            re_anchor(spawn, [2000.0, 88.0, 0.5], [1995.0, 88.0, 0.5]),
            None
        );
        // flood-move claims a spot 200 blocks away; the server, which took none of its moves, sends it back to
        // the spawn.
        assert_eq!(re_anchor(spawn, [200.5, 88.0, 0.5], spawn), None);
        // A /tp 700 blocks away moves it: its walk centres there from now on.
        let to = [-600.5, 88.0, 380.5];
        assert_eq!(re_anchor(spawn, [10.0, 88.0, 5.0], to), Some(to));
        // Vanilla's cutoff: 64 blocks is still a correction, 64.5 a jump.
        assert_eq!(re_anchor(spawn, spawn, [64.5, 64.0, 0.5]), None);
        assert_eq!(
            re_anchor(spawn, spawn, [65.0, 64.0, 0.5]),
            Some([65.0, 64.0, 0.5])
        );
    }

    #[test]
    fn crits_alternate_a_falling_swing_and_a_grounded_one() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [1.0, 64.0, 0.0]);
        let (mut since, mut crits) = (SWORD_COOLDOWN_TICKS, Crits::default());
        let mut last_y = pos[1];
        let mut hits = Vec::new();
        for tick in 0..120u32 {
            let hit = crits.tick(&mut pos, target, &mut since);
            if hit.is_some() {
                hits.push((tick, crits_state(pos[1], last_y)));
            }
            last_y = pos[1];
        }
        assert!(hits.len() >= 6, "{hits:?}");
        for (i, w) in hits.windows(2).enumerate() {
            assert!(
                w[1].0 - w[0].0 >= SWORD_COOLDOWN_TICKS,
                "full strength each time: {hits:?}"
            );
            assert_ne!(w[0].1, w[1].1, "swing {i} and the next alternate: {hits:?}");
        }
        // A crit lands in the air, on the way down; a sweep from the ground.
        assert!(hits.iter().any(|h| h.1 == "falling") && hits.iter().any(|h| h.1 == "ground"));
        assert!(pos[1] >= 64.0);
    }

    fn crits_state(y: f64, before: f64) -> &'static str {
        if y == 64.0 {
            "ground"
        } else if y < before {
            "falling"
        } else {
            "rising"
        }
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        assert_eq!(percentile(&[], 50), 0);
        assert_eq!(percentile(&[7], 99), 7);
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&v, 50), 50);
        assert_eq!(percentile(&v, 99), 99);
        assert_eq!(percentile(&[10, 20, 30, 40], 50), 20);
    }

    #[test]
    fn join_summary_sorts_and_reports_max() {
        let s = join_summary(vec![300, 100, 200]);
        assert_eq!(s["count"], 3);
        assert_eq!(s["p50_ms"], 200);
        assert_eq!(s["p99_ms"], 300);
        assert_eq!(s["max_ms"], 300);
        assert_eq!(join_summary(vec![])["count"], 0);
    }

    #[test]
    fn bot_bytes_come_from_the_connection_counters() {
        let bot = Bot::default();
        assert_eq!((bot.bytes_in(), bot.bytes_out()), (0, 0));
        let counters = Arc::new(Counters::default());
        counters.bytes_in.store(1234, Ordering::Relaxed);
        counters.bytes_out.store(56, Ordering::Relaxed);
        lock(&bot.counters).push(counters);
        assert_eq!((bot.bytes_in(), bot.bytes_out()), (1234, 56));
    }

    /// --clicks: a steady row keeps its rate to the click, a jittered one keeps it on average, none is none.
    #[test]
    fn the_clicker_keeps_its_rate() {
        let clicks = |rate, jitter| {
            let mut random = Random(7);
            let mut clicker = Clicker::new(rate, jitter);
            (0..2000).map(|_| clicker.tick(&mut random)).sum::<u32>()
        };
        assert_eq!(clicks(0.0, 0.0), 0);
        assert!((1299..=1300).contains(&clicks(13.0, 0.0)));
        assert!((1260..=1340).contains(&clicks(13.0, 0.15)));
    }
}
