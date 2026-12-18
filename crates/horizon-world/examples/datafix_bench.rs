//! Times the datafix upgrade of old-DataVersion saves (the first-open cost of
//! an old world): chunks, entity chunks and a player shape at several
//! DataVersions, upgraded through the public `datafix` APIs.
//!
//!     cargo run --profile fast -p horizon-world --example datafix_bench -- [--json] [--small] [--chunks N] [--rounds R] [--resources DIR]
//!
//! `--small` (few fixtures, one round) is sized for valgrind/callgrind.
//! `--resources DIR` points the pre-1.13 tables (`datafix-tables.json`) at
//! DIR; without it the pre-flattening fixtures are skipped.
//!
//! Fixtures are built once, then cloned outside the timed region (a real
//! upgrade starts from a freshly decoded tag). Every round must produce the
//! same sha256 over the NBT-encoded upgraded tags or the bench exits
//! non-zero; the printed `sha256` is the cross-arm oracle (byte-identical
//! migrated output).
use horizon_core::nbt::{Limits, NamedTag, Tag, write_named};
use horizon_world::datafix::schema::Ty;
use horizon_world::datafix::{set_resources, update_chunk, update_player, update_region_tag};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf, time::Instant};

fn s(v: &str) -> Tag {
    Tag::String(v.into())
}
fn items(list: Vec<Tag>) -> Tag {
    Tag::List(list)
}
fn old_stack(id: &str, count: i8) -> Tag {
    Tag::compound([
        ("id", s(id)),
        ("Count", Tag::Byte(count)),
        ("Damage", Tag::Short(0)),
    ])
}
fn sign_old() -> Tag {
    Tag::compound([
        ("id", s("minecraft:sign")),
        ("x", Tag::Int(1)),
        ("y", Tag::Int(64)),
        ("z", Tag::Int(2)),
        ("Text1", s("{\"text\":\"north\"}")),
        ("Text2", s("\"\"")),
        ("Text3", s("\"\"")),
        ("Text4", s("\"\"")),
        ("Color", s("black")),
        ("GlowingText", Tag::Byte(0)),
    ])
}
fn chest_old(with_items: bool) -> Tag {
    let mut c = Tag::compound([
        ("id", s("minecraft:chest")),
        ("x", Tag::Int(3)),
        ("y", Tag::Int(64)),
        ("z", Tag::Int(4)),
    ]);
    if with_items && let Tag::Compound(map) = &mut c {
        map.insert(
            "Items".into(),
            items(vec![
                old_stack("minecraft:diamond_sword", 1),
                old_stack("minecraft:apple", 7),
                old_stack("minecraft:stone", 64),
            ]),
        );
    }
    c
}
fn villager_old() -> Tag {
    Tag::compound([
        ("id", s("minecraft:villager")),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(0.5f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
            ]),
        ),
        ("Profession", Tag::Int(1)),
        ("Career", Tag::Int(2)),
        ("CareerLevel", Tag::Int(1)),
        ("Health", Tag::Float(20.0f32.to_bits())),
        (
            "Offers",
            Tag::compound([(
                "Recipes",
                items(vec![Tag::compound([
                    ("buy", old_stack("minecraft:emerald", 1)),
                    ("sell", old_stack("minecraft:bread", 4)),
                    ("maxUses", Tag::Short(16)),
                ])]),
            )]),
        ),
        (
            "Passengers",
            items(vec![Tag::compound([
                ("id", s("minecraft:villager")),
                ("Profession", Tag::Int(2)),
                ("Career", Tag::Int(1)),
                ("CareerLevel", Tag::Int(1)),
                ("Health", Tag::Float(20.0f32.to_bits())),
            ])]),
        ),
    ])
}
fn pig_old() -> Tag {
    Tag::compound([
        ("id", s("minecraft:pig")),
        (
            "Pos",
            Tag::List(vec![
                Tag::Double(1.5f64.to_bits()),
                Tag::Double(64.0f64.to_bits()),
            ]),
        ),
        ("Health", Tag::Float(10.0f32.to_bits())),
    ])
}
fn item_entity_old() -> Tag {
    Tag::compound([
        ("id", s("minecraft:item")),
        (
            "Item",
            Tag::compound([
                ("id", s("minecraft:diamond")),
                ("Count", Tag::Byte(3)),
                ("tag", Tag::compound([("Damage", Tag::Int(0))])),
            ]),
        ),
        ("Health", Tag::Short(5)),
    ])
}

/// A post-1.18 chunk (sections/block_entities/entities at the root).
fn modern_chunk(version: i32, variant: i32) -> Tag {
    let palette: Vec<Tag> = ["minecraft:stone", "minecraft:dirt", "minecraft:grass_block"]
        .iter()
        .map(|n| {
            Tag::compound([
                ("Name", s(n)),
                ("Properties", Tag::compound([("axis", s("y"))])),
            ])
        })
        .collect();
    let sections: Vec<Tag> = (0..3)
        .map(|i| {
            Tag::compound([
                ("Y", Tag::Byte(i as i8 - 1)),
                (
                    "block_states",
                    Tag::compound([
                        ("palette", items(palette.clone())),
                        ("data", Tag::LongArray(vec![0; 256])),
                    ]),
                ),
                (
                    "biomes",
                    Tag::compound([(
                        "palette",
                        items(vec![s("minecraft:plains"), s("minecraft:forest")]),
                    )]),
                ),
            ])
        })
        .collect();
    Tag::compound([
        ("DataVersion", Tag::Int(version)),
        ("Status", s("minecraft:full")),
        ("xPos", Tag::Int(variant)),
        ("zPos", Tag::Int(0)),
        ("sections", items(sections)),
        ("block_entities", items(vec![sign_old(), chest_old(true)])),
        (
            "entities",
            items(vec![villager_old(), pig_old(), item_entity_old()]),
        ),
        (
            "block_ticks",
            items(vec![Tag::compound([
                ("i", s("minecraft:stone")),
                ("t", Tag::Int(3)),
            ])]),
        ),
    ])
}

/// A pre-1.18 chunk: everything under `Level`. Before the flattening
/// (`legacy_names`, DV 99/−1) a section is numeric — a `Blocks` byte array
/// of block ids plus a `Data` nibble array of metadata, the shape
/// `chunk_flatten` converts; from 1519 on it carries a `Palette` and
/// long-packed `BlockStates` (the shape the 2832 fix reads).
fn level_chunk(version: i32, variant: i32, legacy_names: bool) -> Tag {
    let sections: Vec<Tag> = (0..2)
        .map(|i| {
            if legacy_names {
                // 1.12 numeric ids: 1 stone, 2 grass, 3 dirt, 17 log; the
                // `Data` nibble is the metadata (log axis), 0 elsewhere.
                let mut blocks = vec![0u8; 4096];
                let mut data = vec![0u8; 2048];
                for (idx, block) in blocks.iter_mut().enumerate() {
                    let id = [1u8, 2, 3, 17][(idx >> 10) % 4];
                    *block = id;
                    if id == 17 && idx % 2 == 0 {
                        data[idx >> 1] |= 1;
                    }
                }
                Tag::compound([
                    ("Y", Tag::Byte(i as i8)),
                    ("Blocks", Tag::ByteArray(blocks)),
                    ("Data", Tag::ByteArray(data)),
                ])
            } else {
                let palette: Vec<Tag> = ["stone", "dirt", "grass"]
                    .iter()
                    .map(|n| {
                        Tag::compound([
                            ("Name", s(&format!("minecraft:{n}"))),
                            ("Properties", Tag::compound([("variant", s("stone"))])),
                        ])
                    })
                    .collect();
                Tag::compound([
                    ("Y", Tag::Byte(i as i8)),
                    ("Palette", items(palette)),
                    ("BlockStates", Tag::LongArray(vec![0; 256])),
                ])
            }
        })
        .collect();
    let (sign, chest) = if legacy_names {
        (
            Tag::compound([
                ("id", s("Sign")),
                ("x", Tag::Int(1)),
                ("y", Tag::Int(64)),
                ("z", Tag::Int(2)),
                ("Text1", s("{\"text\":\"old\"}")),
                ("Text2", s("\"\"")),
                ("Text3", s("\"\"")),
                ("Text4", s("\"\"")),
            ]),
            Tag::compound([
                ("id", s("Chest")),
                ("x", Tag::Int(3)),
                ("y", Tag::Int(64)),
                ("z", Tag::Int(4)),
                ("Items", items(vec![old_stack("minecraft:apple", 2)])),
            ]),
        )
    } else {
        (sign_old(), chest_old(true))
    };
    Tag::compound([
        ("DataVersion", Tag::Int(version)),
        ("Status", s("minecraft:full")),
        (
            "Level",
            Tag::compound([
                ("xPos", Tag::Int(variant)),
                ("zPos", Tag::Int(0)),
                ("TerrainPopulated", Tag::Byte(1)),
                ("Sections", items(sections)),
                ("TileEntities", items(vec![sign, chest])),
                ("Entities", items(vec![villager_old(), pig_old()])),
                ("TileTicks", items(vec![Tag::compound([("i", s("stone"))])])),
            ]),
        ),
    ])
}

fn entity_chunk(version: i32) -> Tag {
    Tag::compound([
        ("DataVersion", Tag::Int(version)),
        (
            "Entities",
            items(vec![villager_old(), pig_old(), item_entity_old()]),
        ),
    ])
}

fn player_old() -> Tag {
    Tag::compound([
        ("DataVersion", Tag::Int(3465)),
        (
            "Inventory",
            items(vec![Tag::compound([
                ("Slot", Tag::Byte(0)),
                ("id", s("minecraft:diamond_sword")),
                ("Count", Tag::Byte(1)),
                (
                    "tag",
                    Tag::compound([
                        ("Damage", Tag::Int(5)),
                        (
                            "display",
                            Tag::compound([("Name", s("{\"text\":\"Blade\"}"))]),
                        ),
                    ]),
                ),
            ])]),
        ),
        ("Health", Tag::Float(20.0f32.to_bits())),
    ])
}

enum Fixture {
    Chunk(Tag),
    Entities(Tag),
    Player(Tag),
}

fn upgrade(f: &mut Fixture) {
    match f {
        Fixture::Chunk(t) => update_chunk(t, "minecraft:overworld", Some("minecraft:noise")),
        Fixture::Entities(t) => update_region_tag(Ty::EntityChunk, t),
        Fixture::Player(t) => update_player(t),
    }
}

fn digest(tag: &Tag, hasher: &mut Sha256) {
    let named = NamedTag {
        name: "".into(),
        tag: tag.clone(),
    };
    let bytes = write_named(&named, Limits::saved()).expect("upgraded tag encodes");
    hasher.update(bytes);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut json = false;
    let mut small = false;
    let mut chunks: usize = 256;
    let mut rounds: usize = 3;
    let mut resources: Option<PathBuf> = None;
    let mut only: Option<usize> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--small" => small = true,
            "--chunks" => {
                chunks = args[i + 1].parse().expect("--chunks N");
                i += 1;
            }
            "--rounds" => {
                rounds = args[i + 1].parse().expect("--rounds N");
                i += 1;
            }
            "--only" => {
                only = Some(args[i + 1].parse().expect("--only N"));
                i += 1;
            }
            "--resources" => {
                resources = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            other => panic!("unknown arg {other}"),
        }
        i += 1;
    }
    if small {
        chunks = chunks.min(16);
        rounds = 1;
    }
    let has_tables = match &resources {
        Some(dir) => {
            set_resources(dir);
            horizon_world::datafix::tables_available()
        }
        None => horizon_world::datafix::tables_available(),
    };

    // Templates (built outside timing), cycled to `chunks` upgrades per round.
    let mut templates: Vec<Fixture> = vec![
        Fixture::Chunk(modern_chunk(4903, 0)),
        Fixture::Chunk(modern_chunk(3465, 1)),
        Fixture::Chunk(level_chunk(1900, 2, false)),
        Fixture::Entities(entity_chunk(1900)),
        Fixture::Player(player_old()),
    ];
    if has_tables {
        templates.push(Fixture::Chunk(level_chunk(1519, 3, false)));
        templates.push(Fixture::Chunk(level_chunk(99, 4, true)));
        templates.push(Fixture::Chunk(level_chunk(-1, 5, true)));
    }
    if let Some(idx) = only {
        templates = vec![
            templates
                .into_iter()
                .nth(idx)
                .expect("--only within fixtures"),
        ];
    }
    let template_count = templates.len();

    let mut sha256: Option<String> = None;
    let mut samples_ns: Vec<u128> = Vec::new();
    for _round in 0..rounds {
        // Fresh copies outside the timed region.
        let mut batch: Vec<Fixture> = (0..chunks)
            .map(|k| match &templates[k % template_count] {
                Fixture::Chunk(t) => Fixture::Chunk(t.clone()),
                Fixture::Entities(t) => Fixture::Entities(t.clone()),
                Fixture::Player(t) => Fixture::Player(t.clone()),
            })
            .collect();
        let started = Instant::now();
        for f in &mut batch {
            upgrade(f);
        }
        let elapsed = started.elapsed().as_nanos();
        samples_ns.push(elapsed);
        // Oracle over the upgraded output (outside timing).
        let mut hasher = Sha256::new();
        for f in &batch {
            let t = match f {
                Fixture::Chunk(t) | Fixture::Entities(t) | Fixture::Player(t) => t,
            };
            digest(t, &mut hasher);
        }
        let round_sha = format!("{:x}", hasher.finalize());
        if let Some(prev) = &sha256 {
            assert_eq!(prev, &round_sha, "oracle mismatch across rounds");
        } else {
            sha256 = Some(round_sha);
        }
    }
    samples_ns.sort_unstable();
    let median_ns = samples_ns[samples_ns.len() / 2];
    let sha256 = sha256.unwrap();
    let ns_per_chunk = median_ns / chunks.max(1) as u128;
    if json {
        println!(
            "{}",
            json!({
                "chunks": chunks,
                "entities_per_chunk": 3,
                "fixture_kinds": template_count,
                "resources": has_tables,
                "ns_per_chunk": ns_per_chunk,
                "total_ns": median_ns,
                "sha256": sha256,
            })
        );
    } else {
        println!(
            "datafix_bench: {chunks} upgrades, {} ns/chunk median, sha256={sha256}",
            ns_per_chunk
        );
    }
    std::hint::black_box(());
}
