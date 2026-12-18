//! Level, player and saved-data encode/decode/write-read round trips on
//! deterministic synthetic fixtures (no game files):
//!
//!     cargo run --profile fast -p horizon-client-lib --example level_save_bench --
//!         [--small] [--json] [--json=out.json] [--rounds N] [--tickets N]
//!         [--scratch DIR]
//!
//! Stages: `level_write_read` (`write_dat`/`read_dat` of a level.dat-shaped
//! root), `player_write_read` (a player file with inventory, ender chest,
//! attributes, effects and recipes), `level_read_all` (`Level::read`: level.dat
//! plus the `weather`/`world_clocks`/`world_gen_settings`/`game_rules` saved
//! data), `saved_data_read_forced`/`saved_data_read_portal`
//! (`SaveDir::load_forced_chunks`/`load_portal_tickets` over a
//! `chunk_tickets.dat` with `--tickets` tickets), `saved_data_roundtrip`
//! (`SaveDir::save_chunk_tickets`, which reads the tickets back through the
//! saved-data path and rewrites them) and `world_gen_read`
//! (`world_gen_settings`). Every stage is checked against its fixture, and the
//! reported `hash` (FNV-1a over the fixtures' encoded NBT and the reloaded
//! scalars) must be identical between builds.
//!
//! Times are the median per-operation µs over `--rounds` rounds (each round
//! runs the stage's repetitions back to back). `--small` shrinks the ticket
//! fixture and the repetition counts so a run stays near a second.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    chunk::LevelShape,
    save::{Level, SaveDir},
    ticket_levels::PortalTicket,
};
use horizon_core::nbt::{Limits, NamedTag, Tag};
use horizon_world::DATA_VERSION;
use std::{
    collections::HashSet,
    hint::black_box,
    path::{Path, PathBuf},
    time::Instant,
};

type Error = Box<dyn std::error::Error>;

/// A scratch folder this run created (unique by pid, removed on drop).
struct Scratch(PathBuf);
impl Scratch {
    fn new(parent: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        let mut n = 0u32;
        loop {
            let dir = parent.join(format!(
                "horizon-level-save-bench-{}-{n}",
                std::process::id()
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e),
            }
        }
    }
}
impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Deterministic splitmix-ish generator for fixture coordinates/values.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % u64::try_from(hi - lo).unwrap_or(1)) as i32
    }
}

fn s(text: &str) -> Tag {
    Tag::String(text.into())
}
fn f32_tag(value: f32) -> Tag {
    Tag::Float(value.to_bits())
}
fn f64_tag(value: f64) -> Tag {
    Tag::Double(value.to_bits())
}

/// FNV-1a (64-bit) over `bytes`, continuing `hash`.
fn fnv(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}
fn tagged_bytes(tag: &Tag) -> Vec<u8> {
    horizon_core::nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag: tag.clone(),
        },
        Limits::saved(),
    )
    .expect("fixture encodes")
}

/// A level.dat-shaped root tag (`Data` compound, vanilla 26.3 keys).
fn level_fixture() -> Tag {
    Tag::compound([(
        "Data",
        Tag::compound([
            ("LevelName", s("Bench World")),
            ("version", Tag::Int(19133)),
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("GameType", Tag::Int(0)),
            ("Time", Tag::Long(123_456)),
            ("DayTime", Tag::Long(78_900)),
            ("allowCommands", Tag::Byte(0)),
            ("hardcore", Tag::Byte(0)),
            (
                "spawn",
                Tag::compound([
                    ("pos", Tag::IntArray(vec![120, 64, -340])),
                    ("dimension", s("minecraft:overworld")),
                    ("yaw", f32_tag(12.5)),
                    ("pitch", f32_tag(-3.25)),
                ]),
            ),
            (
                "difficulty_settings",
                Tag::compound([
                    ("difficulty", s("normal")),
                    ("hardcore", Tag::Byte(0)),
                    ("locked", Tag::Byte(0)),
                ]),
            ),
            (
                "DataPacks",
                Tag::compound([
                    (
                        "Enabled",
                        Tag::List(vec![s("vanilla"), s("blueprint"), s("trade_rebalance")]),
                    ),
                    ("Disabled", Tag::List(vec![s("old_pack")])),
                ]),
            ),
            (
                "enabled_features",
                Tag::List(vec![s("minecraft:vanilla"), s("minecraft:trade_rebalance")]),
            ),
            (
                "WorldGenSettings",
                Tag::compound([
                    ("seed", Tag::Long(987_654_321)),
                    ("generate_structures", Tag::Byte(1)),
                    ("bonus_chest", Tag::Byte(0)),
                ]),
            ),
        ]),
    )])
}

/// One inventory stack compound with components (enchantments, custom data).
fn stack(slot: i32, id: &str, count: i32, seed: u64) -> Tag {
    Tag::compound([
        ("Slot", Tag::Byte(slot as i8)),
        ("id", s(id)),
        ("count", Tag::Int(count)),
        (
            "components",
            Tag::compound([
                ("minecraft:damage", Tag::Int((seed % 300) as i32)),
                (
                    "minecraft:enchantments",
                    Tag::compound([(
                        "levels",
                        Tag::compound([
                            ("minecraft:sharpness", Tag::Int(5)),
                            ("minecraft:mending", Tag::Int(1)),
                        ]),
                    )]),
                ),
                (
                    "minecraft:custom_data",
                    Tag::compound([
                        ("owner", s("bench-player")),
                        ("note", s("synthetic level_save_bench fixture stack")),
                        ("uses", Tag::Int((seed % 17) as i32)),
                    ]),
                ),
                ("minecraft:item_name", s("Bench item")),
            ]),
        ),
    ])
}

const ITEMS: [&str; 8] = [
    "minecraft:diamond_sword",
    "minecraft:oak_planks",
    "minecraft:cooked_beef",
    "minecraft:ender_pearl",
    "minecraft:elytra",
    "minecraft:shulker_box",
    "minecraft:totem_of_undying",
    "minecraft:beacon",
];

/// A player-file-shaped root: inventory/ender chest, attributes, effects,
/// abilities and the recipe book.
fn player_fixture() -> Tag {
    let mut rng = Rng(0x5EED_0001);
    let inventory: Vec<Tag> = (0..41)
        .map(|slot| {
            stack(
                slot,
                ITEMS[(rng.next() as usize) % ITEMS.len()],
                1 + (rng.next() % 64) as i32,
                rng.next(),
            )
        })
        .collect();
    let ender: Vec<Tag> = (0..27)
        .map(|slot| {
            stack(
                slot,
                ITEMS[(rng.next() as usize) % ITEMS.len()],
                1,
                rng.next(),
            )
        })
        .collect();
    let attributes: Vec<Tag> = [
        "minecraft:generic.max_health",
        "minecraft:generic.movement_speed",
        "minecraft:generic.armor",
        "minecraft:generic.attack_damage",
        "minecraft:player.block_reach",
        "minecraft:player.entity_interaction_range",
    ]
    .iter()
    .map(|id| {
        Tag::compound([
            ("id", s(id)),
            ("base", f64_tag(10.0 + (rng.next() % 100) as f64 / 10.0)),
            (
                "modifiers",
                Tag::List(vec![Tag::compound([
                    ("id", s("minecraft:bench_modifier")),
                    ("amount", f64_tag(0.5)),
                    ("operation", s("add_value")),
                ])]),
            ),
        ])
    })
    .collect();
    Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("UUID", Tag::IntArray(vec![111, -222, 333, -444])),
        (
            "Pos",
            Tag::List(vec![f64_tag(128.5), f64_tag(64.0), f64_tag(-256.25)]),
        ),
        (
            "Motion",
            Tag::List(vec![f64_tag(0.0), f64_tag(-0.0784), f64_tag(0.0)]),
        ),
        ("Rotation", Tag::List(vec![f32_tag(90.0), f32_tag(10.0)])),
        ("Health", f32_tag(20.0)),
        ("foodLevel", Tag::Int(20)),
        ("XpLevel", Tag::Int(37)),
        ("XpTotal", Tag::Int(1395)),
        ("SelectedItemSlot", Tag::Int(3)),
        ("Inventory", Tag::List(inventory)),
        ("EnderItems", Tag::List(ender)),
        ("attributes", Tag::List(attributes)),
        (
            "active_effects",
            Tag::List(vec![
                Tag::compound([
                    ("id", s("minecraft:speed")),
                    ("duration", Tag::Int(1200)),
                    ("amplifier", Tag::Byte(1)),
                ]),
                Tag::compound([
                    ("id", s("minecraft:regeneration")),
                    ("duration", Tag::Int(600)),
                    ("amplifier", Tag::Byte(0)),
                ]),
            ]),
        ),
        (
            "abilities",
            Tag::compound([
                ("flying", Tag::Byte(0)),
                ("mayfly", Tag::Byte(0)),
                ("instabuild", Tag::Byte(0)),
                ("invulnerable", Tag::Byte(0)),
                ("flySpeed", f32_tag(0.05)),
                ("walkSpeed", f32_tag(0.1)),
            ]),
        ),
        (
            "recipeBook",
            Tag::compound([
                ("isGuiOpen", Tag::Byte(1)),
                ("isFilteringCraftable", Tag::Byte(0)),
                (
                    "recipes",
                    Tag::List(
                        (0..240)
                            .map(|i| s(&format!("minecraft:recipe_{i}")))
                            .collect::<Vec<_>>(),
                    ),
                ),
            ]),
        ),
        (
            "stats",
            Tag::compound([
                (
                    "minecraft:custom",
                    Tag::compound([
                        ("minecraft:play_time", Tag::Long(3_600_000)),
                        ("minecraft:jump", Tag::Int(12_345)),
                        ("minecraft:damage_dealt", Tag::Int(67_890)),
                    ]),
                ),
                (
                    "minecraft:mined",
                    Tag::compound([
                        ("minecraft:stone", Tag::Int(54_321)),
                        ("minecraft:deepslate", Tag::Int(9_876)),
                    ]),
                ),
                (
                    "minecraft:crafted",
                    Tag::compound([
                        ("minecraft:oak_planks", Tag::Int(2_048)),
                        ("minecraft:torch", Tag::Int(512)),
                    ]),
                ),
            ]),
        ),
    ])
}

/// `world_gen_settings.dat`'s data: seed, options and per-dimension generators.
fn world_gen_fixture() -> Tag {
    let dimension = |settings: &str, biome: &str| {
        Tag::compound([
            ("type", s("minecraft:noise")),
            (
                "generator",
                Tag::compound([
                    ("type", s("minecraft:noise")),
                    ("settings", s(settings)),
                    (
                        "biome_source",
                        Tag::compound([("type", s("minecraft:multi_noise")), ("preset", s(biome))]),
                    ),
                ]),
            ),
        ])
    };
    Tag::compound([
        ("seed", Tag::Long(987_654_321)),
        ("generate_structures", Tag::Byte(1)),
        ("bonus_chest", Tag::Byte(0)),
        (
            "dimensions",
            Tag::compound([
                (
                    "minecraft:overworld",
                    dimension("minecraft:overworld", "minecraft:overworld"),
                ),
                (
                    "minecraft:the_nether",
                    dimension("minecraft:nether", "minecraft:nether"),
                ),
                (
                    "minecraft:the_end",
                    dimension("minecraft:end", "minecraft:end"),
                ),
            ]),
        ),
    ])
}

/// The `data` of a `chunk_tickets.dat`: preserved other tickets first, then
/// forced, then portal — the order `save_chunk_tickets` rewrites them in, so
/// the roundtrip stage is idempotent. Returns the data tag, the forced set
/// and the portal tickets it encodes.
fn tickets_fixture(count: usize) -> (Tag, HashSet<(i32, i32)>, Vec<PortalTicket>) {
    let (others, forced_n, portal_n) = (count / 8, count / 2, count - count / 8 - count / 2);
    let mut tickets: Vec<Tag> = Vec::with_capacity(count);
    let mut rng = Rng(0x5EED_0002);
    for i in 0..others {
        tickets.push(Tag::compound([
            ("type", s("example:loader")),
            ("level", Tag::Int(30)),
            (
                "chunk_pos",
                Tag::IntArray(vec![i as i32 - 4_000, 7_000 - i as i32]),
            ),
            ("ticks_left", Tag::Long(i as i64 + 1)),
            ("owner", s(&format!("bench-{i}"))),
        ]));
    }
    let mut forced: HashSet<(i32, i32)> = HashSet::new();
    let mut forced_coords: Vec<(i32, i32)> = Vec::with_capacity(forced_n);
    for _ in 0..forced_n {
        let pos = (rng.range(-30_000, 30_000), rng.range(-30_000, 30_000));
        forced_coords.push(pos);
        forced.insert(pos);
    }
    forced_coords.sort_unstable();
    forced_coords.dedup();
    for &(x, z) in &forced_coords {
        tickets.push(Tag::compound([
            ("type", s("minecraft:forced")),
            ("level", Tag::Int(31)),
            ("chunk_pos", Tag::IntArray(vec![x, z])),
        ]));
    }
    let mut portal = Vec::with_capacity(portal_n);
    for _ in 0..portal_n {
        let ticket = PortalTicket {
            chunk: (rng.range(-30_000, 30_000), rng.range(-30_000, 30_000)),
            level: 3,
            ticks_left: rng.range(0, 10_000) as i64,
        };
        let mut tag = Tag::compound([
            ("type", s("minecraft:portal")),
            ("level", Tag::Int(ticket.level)),
            (
                "chunk_pos",
                Tag::IntArray(vec![ticket.chunk.0, ticket.chunk.1]),
            ),
        ]);
        if ticket.ticks_left != 0
            && let Tag::Compound(map) = &mut tag
        {
            map.insert("ticks_left".into(), Tag::Long(ticket.ticks_left));
        }
        tickets.push(tag);
        portal.push(ticket);
    }
    (
        Tag::compound([("tickets", Tag::List(tickets))]),
        forced,
        portal,
    )
}

fn saved_wrapper(data: Tag) -> Tag {
    Tag::compound([("data", data), ("DataVersion", Tag::Int(DATA_VERSION))])
}

/// Median per-operation µs of `reps` runs of `op`, over `rounds` rounds. One
/// untimed warmup op runs first.
fn stage(rounds: usize, reps: usize, mut op: impl FnMut()) -> f64 {
    op();
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let start = Instant::now();
        for _ in 0..reps {
            op();
        }
        samples.push(start.elapsed().as_secs_f64() * 1e6 / reps as f64);
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

struct Row {
    name: &'static str,
    us: f64,
    bytes: usize,
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let rounds: usize = flag_value(&args, "--rounds")
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(if small { 3 } else { 5 })
        .max(1);
    let tickets: usize = flag_value(&args, "--tickets")
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(if small { 4_096 } else { 16_384 })
        .max(8);
    let json_path = args
        .iter()
        .find_map(|a| a.strip_prefix("--json="))
        .map(str::to_owned)
        .or_else(|| (args.iter().any(|a| a == "--json")).then(String::new));
    let scratch_parent: PathBuf = flag_value(&args, "--scratch")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let scratch = Scratch::new(&scratch_parent)?;
    let world = scratch.join("world");
    let dimension_dir = world.join("dimensions/minecraft/overworld");
    let saved_dir = world.join("data/minecraft");
    let dimension_saved_dir = dimension_dir.join("data/minecraft");
    std::fs::create_dir_all(&saved_dir)?;
    std::fs::create_dir_all(&dimension_saved_dir)?;

    // Fixtures and the files that do not change between rounds.
    let level = level_fixture();
    let player = player_fixture();
    let world_gen = world_gen_fixture();
    let weather = Tag::compound([
        ("raining", Tag::Byte(0)),
        ("thundering", Tag::Byte(0)),
        ("clear_weather_time", Tag::Int(0)),
        ("rain_time", Tag::Int(12_000)),
        ("thunder_time", Tag::Int(45_678)),
    ]);
    let clocks = Tag::compound([
        (
            "minecraft:overworld",
            Tag::compound([("total_ticks", Tag::Long(123_456))]),
        ),
        (
            "minecraft:the_end",
            Tag::compound([("total_ticks", Tag::Long(0))]),
        ),
    ]);
    let rules = Tag::compound([
        ("do_daylight_cycle", Tag::Int(1)),
        ("keep_inventory", Tag::Int(0)),
        ("mob_griefing", Tag::Int(1)),
        ("max_entity_cramming", Tag::Int(24)),
    ]);
    for (name, data) in [
        ("weather", weather),
        ("world_clocks", clocks),
        ("game_rules", rules),
        ("world_gen_settings", world_gen.clone()),
    ] {
        horizon_client::save::write_dat(
            &saved_dir.join(format!("{name}.dat")),
            saved_wrapper(data),
        )?;
    }
    let (tickets_data, forced, portal) = tickets_fixture(tickets);
    horizon_client::save::write_dat(
        &dimension_saved_dir.join("chunk_tickets.dat"),
        saved_wrapper(tickets_data.clone()),
    )?;
    let saves = SaveDir::new(dimension_dir.clone(), LevelShape::OVERWORLD);

    // Oracle: every fixture round-trips exactly, and saved data reloads to
    // the same forced set / portal list / world-gen settings.
    let level_path = world.join("level.dat");
    horizon_client::save::write_dat(&level_path, level.clone())?;
    assert_eq!(
        horizon_client::save::read_dat(&level_path).as_ref(),
        Some(&level),
        "level.dat roundtrip"
    );
    let player_path = world.join("players/data/bench-player.dat");
    horizon_client::save::write_dat(&player_path, player.clone())?;
    assert_eq!(
        horizon_client::save::read_player_dat(&player_path).as_ref(),
        Some(&player),
        "player roundtrip"
    );
    assert_eq!(saves.load_forced_chunks(), forced, "forced chunks reload");
    let mut reloaded_portal = saves.load_portal_tickets();
    reloaded_portal.sort_by_key(|t| (t.chunk, t.level, t.ticks_left));
    let mut expected_portal = portal.clone();
    expected_portal.sort_by_key(|t| (t.chunk, t.level, t.ticks_left));
    assert_eq!(reloaded_portal, expected_portal, "portal tickets reload");
    assert_eq!(
        horizon_client::save::world_gen_settings(&world).as_ref(),
        Some(&world_gen),
        "world_gen_settings reload"
    );
    let level_read = Level::read(&world).expect("level reads");
    assert_eq!(level_read.seed, 987_654_321);
    assert_eq!(level_read.day_time, 123_456);
    assert_eq!(level_read.time, 123_456);

    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for tag in [&level, &player, &world_gen, &tickets_data] {
        hash = fnv(hash, &tagged_bytes(tag));
    }
    hash = fnv(hash, &level_read.seed.to_le_bytes());
    hash = fnv(hash, &level_read.day_time.to_le_bytes());
    hash = fnv(hash, &level_read.game_rules.len().to_le_bytes());
    hash = fnv(hash, &(forced.len() as u64).to_le_bytes());
    hash = fnv(hash, &(portal.len() as u64).to_le_bytes());

    // Repetitions per round, per stage.
    let scale = if small {
        (5usize, 10usize, 30usize, 3usize, 20usize)
    } else {
        (15, 30, 90, 10, 60)
    };
    let (reps_small, reps_level, reps_saved, reps_write, reps_gen) = scale;
    let mut rows: Vec<Row> = Vec::new();

    let us = stage(rounds, reps_small, || {
        horizon_client::save::write_dat(&level_path, level.clone()).unwrap();
        black_box(horizon_client::save::read_dat(&level_path));
    });
    rows.push(Row {
        name: "level_write_read",
        us,
        bytes: tagged_bytes(&level).len(),
    });

    let us = stage(rounds, reps_small, || {
        horizon_client::save::write_dat(&player_path, player.clone()).unwrap();
        black_box(horizon_client::save::read_player_dat(&player_path));
    });
    rows.push(Row {
        name: "player_write_read",
        us,
        bytes: tagged_bytes(&player).len(),
    });

    let us = stage(rounds, reps_level, || {
        black_box(Level::read(&world));
    });
    rows.push(Row {
        name: "level_read_all",
        us,
        bytes: tagged_bytes(&level).len(),
    });

    let us = stage(rounds, reps_saved, || {
        black_box(saves.load_forced_chunks().len());
    });
    rows.push(Row {
        name: "saved_data_read_forced",
        us,
        bytes: tagged_bytes(&tickets_data).len(),
    });

    let us = stage(rounds, reps_saved, || {
        black_box(saves.load_portal_tickets().len());
    });
    rows.push(Row {
        name: "saved_data_read_portal",
        us,
        bytes: tagged_bytes(&tickets_data).len(),
    });

    let us = stage(rounds, reps_write, || {
        saves.save_chunk_tickets(&forced, &portal).unwrap();
    });
    rows.push(Row {
        name: "saved_data_roundtrip",
        us,
        bytes: tagged_bytes(&tickets_data).len(),
    });

    let us = stage(rounds, reps_gen, || {
        black_box(horizon_client::save::world_gen_settings(&world));
    });
    rows.push(Row {
        name: "world_gen_read",
        us,
        bytes: tagged_bytes(&world_gen).len(),
    });

    // The roundtrip stage rewrites chunk_tickets.dat; the complete payload
    // on disk afterwards (preserved tickets, forced chunks with their
    // levels, portal tickets with their ticks_left) must still be the
    // fixture's, not just the forced set.
    assert_eq!(
        horizon_client::save::read_saved_dat(&dimension_saved_dir.join("chunk_tickets.dat"))
            .and_then(|root| root.get("data").cloned()),
        Some(tickets_data.clone()),
        "complete chunk_tickets payload after roundtrip"
    );
    assert_eq!(
        saves.load_forced_chunks(),
        forced,
        "forced chunks after roundtrip"
    );

    let total_us: f64 = rows.iter().map(|r| r.us).sum();
    let json = {
        let stages: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{{\"name\":\"{}\",\"us_per_op\":{:.3},\"bytes\":{}}}",
                    r.name, r.us, r.bytes
                )
            })
            .collect();
        format!(
            "{{\"bench\":\"level_save_bench\",\"small\":{},\"tickets\":{},\"rounds\":{},\"hash\":\"{hash:016x}\",\"total_us\":{total_us:.3},\"stages\":[{}]}}",
            if small { "true" } else { "false" },
            tickets,
            rounds,
            stages.join(",")
        )
    };
    match &json_path {
        Some(path) if !path.is_empty() => {
            std::fs::write(path, &json)?;
            for row in &rows {
                println!("{} {:.1} µs/op ({} bytes)", row.name, row.us, row.bytes);
            }
            println!("hash {hash:016x}, total {total_us:.1} µs/op over stages");
        }
        Some(_) => println!("{json}"),
        None => {
            for row in &rows {
                println!("{} {:.1} µs/op ({} bytes)", row.name, row.us, row.bytes);
            }
            println!("hash {hash:016x}, total {total_us:.1} µs/op over stages");
        }
    }
    Ok(())
}
