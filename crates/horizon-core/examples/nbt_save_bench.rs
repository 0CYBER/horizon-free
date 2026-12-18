//! Deterministic encode/decode baseline for saved-game NBT: `cargo run
//! --profile fast -p horizon-core --example nbt_save_bench -- [--json]
//! [--small] [--repeats N]`.
//!
//! Fixtures are fixed-seed and cover every tag type in saved-chunk shapes
//! (palettes, packed long arrays, heightmaps, light byte arrays, entity and
//! block-entity lists). Every repeat re-encodes and re-decodes all fixtures,
//! checks the roundtrip is byte-identical, and hashes all outputs; a hash
//! mismatch exits non-zero. Timed regions exclude fixture construction and
//! dropping the decoded trees.
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    version::DATA_VERSION,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, process::ExitCode, time::Instant};

/// xorshift64* with a fixed seed: fixture bytes are identical on every run.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
    /// Light-nibble-like bytes: a small value range, so fixtures compress the
    /// way real light arrays do.
    fn nibbles(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() & 0xF) as u8).collect()
    }
    fn longs(&mut self, n: usize) -> Vec<i64> {
        (0..n).map(|_| self.next() as i64).collect()
    }
    fn small_longs(&mut self, n: usize, bits: u32) -> Vec<i64> {
        (0..n)
            .map(|_| (self.next() & ((1u64 << bits) - 1)) as i64)
            .collect()
    }
}

fn text(value: &str) -> Tag {
    Tag::String(value.into())
}
fn empty_compound() -> Tag {
    Tag::compound(std::iter::empty::<(&'static str, Tag)>())
}
fn double_list(rng: &mut Rng, n: usize, lo: f64, hi: f64) -> Tag {
    Tag::List(
        (0..n)
            .map(|_| Tag::Double((lo + rng.next() as f64 / u64::MAX as f64 * (hi - lo)).to_bits()))
            .collect(),
    )
}

const BLOCK_NAMES: [&str; 10] = [
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:oak_log",
    "minecraft:oak_leaves",
    "minecraft:sand",
    "minecraft:water",
    "minecraft:bedrock",
    "minecraft:chest",
    "minecraft:iron_ore",
];
const BIOME_NAMES: [&str; 4] = [
    "minecraft:plains",
    "minecraft:forest",
    "minecraft:desert",
    "minecraft:deep_dark",
];

fn palette_entry(rng: &mut Rng) -> Tag {
    let mut entries = vec![("Name", text(BLOCK_NAMES[rng.below(10) as usize]))];
    if rng.below(2) == 0 {
        entries.push((
            "Properties",
            Tag::compound([
                ("axis", text("y")),
                ("waterlogged", text("false")),
                ("facing", text("north")),
            ]),
        ));
    }
    Tag::compound(entries)
}

fn block_entity(rng: &mut Rng, x: i32, y: i32, z: i32) -> Tag {
    let items = (0..rng.below(10))
        .map(|slot| {
            Tag::compound([
                ("Slot", Tag::Byte(slot as i8)),
                ("id", text("minecraft:diamond")),
                ("count", Tag::Int(1 + rng.below(64) as i32)),
            ])
        })
        .collect();
    Tag::compound([
        ("x", Tag::Int(x)),
        ("y", Tag::Int(y)),
        ("z", Tag::Int(z)),
        ("id", text("minecraft:chest")),
        ("Items", Tag::List(items)),
        ("CustomName", text("Loot ☃")),
        ("LootTable", text("minecraft:chests/simple_dungeon")),
    ])
}

fn entity(rng: &mut Rng, index: usize) -> Tag {
    let attributes: Vec<Tag> = (0..1 + rng.below(3))
        .map(|_| {
            Tag::compound([
                ("Name", text("minecraft:generic.movement_speed")),
                ("Base", Tag::Double(0.1f64.to_bits())),
                (
                    "Modifiers",
                    Tag::List(vec![Tag::compound([
                        (
                            "UUID",
                            Tag::IntArray(rng.longs(4).iter().map(|v| *v as i32).collect()),
                        ),
                        ("Amount", Tag::Double(0.05f64.to_bits())),
                        ("Operation", Tag::String("add_value".into())),
                    ])]),
                ),
            ])
        })
        .collect();
    Tag::compound([
        ("id", text("minecraft:zombie")),
        ("Pos", double_list(rng, 3, -300.0, 300.0)),
        ("Motion", double_list(rng, 3, -1.0, 1.0)),
        (
            "Rotation",
            Tag::List(vec![
                Tag::Float(((rng.next() % 360) as f32).to_bits()),
                Tag::Float(0.0f32.to_bits()),
            ]),
        ),
        (
            "UUID",
            Tag::IntArray(rng.longs(4).iter().map(|v| *v as i32).collect()),
        ),
        ("Health", Tag::Float(20.0f32.to_bits())),
        ("FallDistance", Tag::Float(0.0f32.to_bits())),
        ("Fire", Tag::Short(-20)),
        ("Air", Tag::Short(300)),
        ("OnGround", Tag::Byte(1)),
        ("HurtTime", Tag::Short(0)),
        ("Anger", Tag::Int(index as i32)),
        ("HandItems", Tag::List(vec![empty_compound()])),
        ("Attributes", Tag::List(attributes)),
        (
            "Passengers",
            Tag::List(vec![Tag::compound([
                ("id", text("minecraft:skeleton")),
                ("Pos", double_list(rng, 3, 0.0, 1.0)),
            ])]),
        ),
    ])
}

fn section(rng: &mut Rng, y: i32, dense: bool) -> Tag {
    let palette: Vec<Tag> = (0..if dense { 24 } else { 1 + rng.below(6) })
        .map(|_| palette_entry(rng))
        .collect();
    let data = if dense {
        rng.small_longs(256, 15)
    } else {
        rng.longs(256)
    };
    let biome_palette: Vec<Tag> = (0..1 + rng.below(3))
        .map(|_| Tag::compound([("Name", text(BIOME_NAMES[rng.below(4) as usize]))]))
        .collect();
    Tag::compound([
        ("Y", Tag::Byte(y as i8)),
        (
            "block_states",
            Tag::compound([
                ("palette", Tag::List(palette)),
                ("data", Tag::LongArray(data)),
            ]),
        ),
        (
            "fluid_states",
            Tag::compound([
                (
                    "palette",
                    Tag::List(vec![Tag::compound([("Name", text("minecraft:empty"))])]),
                ),
                ("data", Tag::LongArray(rng.small_longs(64, 4))),
            ]),
        ),
        (
            "biome_states",
            Tag::compound([
                ("palette", Tag::List(biome_palette)),
                ("data", Tag::LongArray(rng.small_longs(64, 4))),
            ]),
        ),
        ("SkyLight", Tag::ByteArray(rng.nibbles(2048))),
        ("BlockLight", Tag::ByteArray(rng.nibbles(2048))),
    ])
}

fn tick_list(rng: &mut Rng, count: usize, kind: &str) -> Tag {
    Tag::List(
        (0..count)
            .map(|_| {
                Tag::compound([
                    ("x", Tag::Int(rng.below(16) as i32)),
                    ("y", Tag::Int(rng.below(384) as i32 - 64)),
                    ("z", Tag::Int(rng.below(16) as i32)),
                    ("t", Tag::Int(rng.below(1000) as i32)),
                    ("p", Tag::Int(0)),
                    ("i", text(kind)),
                ])
            })
            .collect(),
    )
}

fn chunk_root(rng: &mut Rng, x: i32, z: i32, sections: usize, block_entities: usize) -> NamedTag {
    let section_tags: Vec<Tag> = (0..sections)
        .map(|i| section(rng, i as i32 - 4, i % 3 == 0))
        .collect();
    let block_entity_tags: Vec<Tag> = (0..block_entities)
        .map(|i| block_entity(rng, x * 16 + i as i32 % 16, 64, z * 16 + i as i32 / 16))
        .collect();
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            ("yPos", Tag::Int(-4)),
            ("sections", Tag::List(section_tags)),
            (
                "Heightmaps",
                Tag::compound([
                    ("MOTION_BLOCKING", Tag::LongArray(rng.small_longs(37, 12))),
                    ("WORLD_SURFACE", Tag::LongArray(rng.small_longs(37, 12))),
                    (
                        "MOTION_BLOCKING_NO_LEAVES",
                        Tag::LongArray(rng.small_longs(37, 12)),
                    ),
                    ("OCEAN_FLOOR", Tag::LongArray(rng.small_longs(37, 12))),
                ]),
            ),
            ("block_entities", Tag::List(block_entity_tags)),
            ("block_ticks", tick_list(rng, 12, "minecraft:redstone")),
            ("fluid_ticks", tick_list(rng, 5, "minecraft:water")),
            (
                "PostProcessing",
                Tag::List(vec![Tag::List(vec![Tag::IntArray(vec![0, 1, 2])])]),
            ),
            ("Status", text("minecraft:full")),
            ("lastUpdate", Tag::Long(123_456_789)),
            ("InhabitedTime", Tag::Long(42_000)),
            ("isLightOn", Tag::Byte(1)),
            (
                "structures",
                Tag::compound([
                    ("starts", empty_compound()),
                    ("References", empty_compound()),
                ]),
            ),
        ]),
    }
}

/// Pre-1.18 chunk shape (a `Level` compound with nibble `Data`/`Add` section
/// arrays and numeric-era `Entities`/`TileEntities`): shape only, so the
/// encode/decode cost of older saves stays visible beside current ones.
fn legacy_chunk(rng: &mut Rng, sections: usize) -> NamedTag {
    let section_tags: Vec<Tag> = (0..sections)
        .map(|i| {
            Tag::compound([
                ("Y", Tag::Byte(i as i8)),
                ("Blocks", Tag::ByteArray(rng.bytes(4096))),
                ("Data", Tag::ByteArray(rng.nibbles(2048))),
                ("BlockLight", Tag::ByteArray(rng.nibbles(2048))),
                ("SkyLight", Tag::ByteArray(rng.nibbles(2048))),
                ("Add", Tag::ByteArray(rng.nibbles(2048))),
            ])
        })
        .collect();
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(1343)),
            (
                "Level",
                Tag::compound([
                    ("xPos", Tag::Int(3)),
                    ("zPos", Tag::Int(-2)),
                    ("TerrainPopulated", Tag::Byte(1)),
                    ("Sections", Tag::List(section_tags)),
                    (
                        "Entities",
                        Tag::List((0..6).map(|i| entity(rng, i)).collect()),
                    ),
                    (
                        "TileEntities",
                        Tag::List((0..4).map(|i| block_entity(rng, i, 64, i)).collect()),
                    ),
                    ("LastPlayed", Tag::Long(987_654_321)),
                    ("SizeOnDisk", Tag::Long(123_456)),
                    (
                        "Player",
                        Tag::compound([
                            ("Pos", double_list(rng, 3, 0.0, 100.0)),
                            ("Motion", double_list(rng, 3, 0.0, 0.1)),
                            ("Health", Tag::Short(20)),
                            ("XpLevel", Tag::Int(30)),
                            ("Inventory", Tag::List(vec![empty_compound()])),
                        ]),
                    ),
                ]),
            ),
        ]),
    }
}

fn scalars(rng: &mut Rng) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("byte", Tag::Byte(-5)),
            ("short", Tag::Short(12_345)),
            ("int", Tag::Int(-123_456_789)),
            ("long", Tag::Long(i64::MIN / 3)),
            ("float", Tag::Float(1.5f32.to_bits())),
            ("double", Tag::Double((-2.25f64).to_bits())),
            ("string", text("minecraft:stone")),
            ("unicode", text("☃é漢字")),
            (
                "bytes",
                Tag::List((0..32).map(|i| Tag::Byte(i as i8)).collect()),
            ),
            (
                "ints",
                Tag::IntArray(rng.longs(64).iter().map(|v| *v as i32).collect()),
            ),
            ("longs", Tag::LongArray(rng.longs(64))),
            (
                "strings",
                Tag::List(vec![text("alpha"), text("beta"), text("☃")]),
            ),
            ("empty_string", text("")),
            ("empty_list", Tag::List(Vec::new())),
            ("empty_compound", empty_compound()),
            ("empty_bytes", Tag::ByteArray(Vec::new())),
        ]),
    }
}

fn arrays(rng: &mut Rng, byte_count: usize, int_count: usize, long_count: usize) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("Bytes", Tag::ByteArray(rng.bytes(byte_count))),
            (
                "Ints",
                Tag::IntArray(rng.longs(int_count).iter().map(|v| *v as i32).collect()),
            ),
            ("Longs", Tag::LongArray(rng.longs(long_count))),
            (
                "Packed",
                Tag::LongArray(rng.small_longs(long_count / 4 + 1, 9)),
            ),
        ]),
    }
}

fn deep(depth: usize) -> NamedTag {
    let mut tag = Tag::compound([("leaf", Tag::Int(42)), ("s", text("bottom"))]);
    for level in 0..depth {
        tag = Tag::compound([
            ("child", tag),
            ("level", Tag::Int(level as i32)),
            ("label", text("depth")),
        ]);
    }
    NamedTag {
        name: "deep".into(),
        tag,
    }
}

#[derive(Clone, Copy)]
struct Scale {
    sections: usize,
    entities: usize,
    block_entities: usize,
    legacy_sections: usize,
    array_bytes: usize,
    array_ints: usize,
    array_longs: usize,
    depth: usize,
}

fn make_fixtures(scale: Scale) -> Vec<(&'static str, NamedTag)> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    vec![
        ("scalars_and_strings", scalars(&mut rng)),
        ("nested_deep", deep(scale.depth)),
        (
            "arrays",
            arrays(
                &mut rng,
                scale.array_bytes,
                scale.array_ints,
                scale.array_longs,
            ),
        ),
        (
            "single_entity",
            NamedTag {
                name: "".into(),
                tag: entity(&mut rng, 0),
            },
        ),
        (
            "entities",
            NamedTag {
                name: "".into(),
                tag: Tag::compound([
                    (
                        "entities",
                        Tag::List((0..scale.entities).map(|i| entity(&mut rng, i)).collect()),
                    ),
                    ("count", Tag::Int(scale.entities as i32)),
                ]),
            },
        ),
        (
            "block_entities",
            NamedTag {
                name: "".into(),
                tag: Tag::compound([(
                    "block_entities",
                    Tag::List(
                        (0..scale.block_entities)
                            .map(|i| block_entity(&mut rng, i as i32, 64, 0))
                            .collect(),
                    ),
                )]),
            },
        ),
        (
            "chunk_root",
            chunk_root(&mut rng, 3, -2, scale.sections, scale.block_entities),
        ),
        (
            "legacy_pre_1_18",
            legacy_chunk(&mut rng, scale.legacy_sections),
        ),
    ]
}

fn type_name(tag: &Tag) -> &'static str {
    match tag {
        Tag::End => "end",
        Tag::Byte(_) => "byte",
        Tag::Short(_) => "short",
        Tag::Int(_) => "int",
        Tag::Long(_) => "long",
        Tag::Float(_) => "float",
        Tag::Double(_) => "double",
        Tag::ByteArray(_) => "byte_array",
        Tag::String(_) => "string",
        Tag::List(_) => "list",
        Tag::Compound(_) => "compound",
        Tag::IntArray(_) => "int_array",
        Tag::LongArray(_) => "long_array",
    }
}

fn tag_counts(root: &Tag) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    let mut work = vec![root];
    while let Some(tag) = work.pop() {
        *counts.entry(type_name(tag)).or_default() += 1;
        match tag {
            Tag::List(values) => work.extend(values.iter()),
            Tag::Compound(values) => work.extend(values.values()),
            _ => {}
        }
    }
    counts
}

fn stats(samples: &[f64]) -> Value {
    fn median(values: &mut [f64]) -> f64 {
        values.sort_unstable_by(f64::total_cmp);
        let high = values.len() / 2;
        if values.len().is_multiple_of(2) {
            values[high - 1].midpoint(values[high])
        } else {
            values[high]
        }
    }
    assert!(!samples.is_empty(), "benchmark must record samples");
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

fn fnv1a64(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
}

struct Fixture {
    name: &'static str,
    root: NamedTag,
    canonical: Vec<u8>,
    counts: BTreeMap<&'static str, usize>,
    tags: usize,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("nbt_save_bench: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut as_json = false;
    let mut small = false;
    let mut repeats = 7usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .ok_or("--repeats needs a count")?
                    .parse()
                    .map_err(|_| "--repeats needs a positive integer")?;
            }
            "--help" | "-h" => {
                println!("Usage: nbt_save_bench [--json] [--small] [--repeats N]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if repeats == 0 {
        return Err("--repeats must be positive".into());
    }
    let scale = if small {
        Scale {
            sections: 4,
            entities: 4,
            block_entities: 4,
            legacy_sections: 3,
            array_bytes: 4096,
            array_ints: 512,
            array_longs: 512,
            depth: 8,
        }
    } else {
        Scale {
            sections: 24,
            entities: 48,
            block_entities: 96,
            legacy_sections: 16,
            array_bytes: 65536,
            array_ints: 8192,
            array_longs: 8192,
            depth: 32,
        }
    };
    let limits = Limits::saved();
    let iterations = if small { 20 } else { 50 };

    let mut fixtures: Vec<Fixture> = Vec::new();
    let mut expected_hash: Option<u64> = None;
    for (name, root) in make_fixtures(scale) {
        let canonical = horizon_core::nbt::write_named(&root, limits).map_err(|e| e.to_string())?;
        // Oracle: decode(encode(x)) re-encodes byte-identically and equals x.
        let (decoded, consumed) =
            horizon_core::nbt::read_named(&canonical, limits).map_err(|e| e.to_string())?;
        if consumed != canonical.len() {
            return Err(format!(
                "{name}: roundtrip consumed {consumed} of {} bytes",
                canonical.len()
            ));
        }
        let reencoded =
            horizon_core::nbt::write_named(&decoded, limits).map_err(|e| e.to_string())?;
        if reencoded != canonical {
            return Err(format!("{name}: roundtrip is not byte-identical"));
        }
        if decoded != root {
            return Err(format!("{name}: decoded tag differs from fixture"));
        }
        let counts = tag_counts(&root.tag);
        let tags = counts.values().sum();
        fixtures.push(Fixture {
            name,
            root,
            canonical,
            counts,
            tags,
        });
    }

    // Hash of all outputs, recomputed on every repeat; mismatch is failure.
    let mut fixture_json = Vec::new();
    let mut total_tags = 0usize;
    let mut total_bytes = 0usize;
    let mut all_encode: Vec<f64> = Vec::with_capacity(repeats);
    let mut all_decode: Vec<f64> = Vec::with_capacity(repeats);
    let mut encode_by_fixture: Vec<Vec<f64>> = vec![Vec::with_capacity(repeats); fixtures.len()];
    let mut decode_by_fixture: Vec<Vec<f64>> = vec![Vec::with_capacity(repeats); fixtures.len()];
    for _ in 0..repeats {
        let mut hash = 0xCBF2_9CE4_8422_2325u64;
        let mut repeat_encode_ns = 0.0f64;
        let mut repeat_decode_ns = 0.0f64;
        for (index, fixture) in fixtures.iter().enumerate() {
            fnv1a64(&mut hash, fixture.name.as_bytes());
            fnv1a64(&mut hash, &fixture.canonical);
            let mut encoded: Vec<Vec<u8>> = Vec::with_capacity(iterations);
            let started = Instant::now();
            for _ in 0..iterations {
                encoded.push(black_box(
                    horizon_core::nbt::write_named(&fixture.root, limits)
                        .map_err(|e| e.to_string())?,
                ));
            }
            let encode_ns = started.elapsed().as_nanos() as f64 / iterations as f64;
            black_box(encoded.iter().map(Vec::len).sum::<usize>());
            drop(encoded);
            let mut decoded: Vec<NamedTag> = Vec::with_capacity(iterations);
            let started = Instant::now();
            for _ in 0..iterations {
                let (root, _) = black_box(
                    horizon_core::nbt::read_named(&fixture.canonical, limits)
                        .map_err(|e| e.to_string())?,
                );
                decoded.push(root);
            }
            let decode_ns = started.elapsed().as_nanos() as f64 / iterations as f64;
            black_box(decoded.len());
            drop(decoded);
            encode_by_fixture[index].push(encode_ns);
            decode_by_fixture[index].push(decode_ns);
            repeat_encode_ns += encode_ns;
            repeat_decode_ns += decode_ns;
        }
        // Hash a fresh encode/decode of every fixture for this repeat.
        for fixture in &fixtures {
            let (decoded, _) = horizon_core::nbt::read_named(&fixture.canonical, limits)
                .map_err(|e| e.to_string())?;
            let reencoded =
                horizon_core::nbt::write_named(&decoded, limits).map_err(|e| e.to_string())?;
            if reencoded != fixture.canonical {
                return Err(format!(
                    "{}: repeat roundtrip is not byte-identical",
                    fixture.name
                ));
            }
            fnv1a64(&mut hash, &reencoded);
        }
        match expected_hash {
            None => expected_hash = Some(hash),
            Some(expected) if expected != hash => {
                return Err("output hash differs between repeats".into());
            }
            _ => {}
        }
        all_encode.push(repeat_encode_ns);
        all_decode.push(repeat_decode_ns);
    }
    for (index, fixture) in fixtures.iter().enumerate() {
        total_tags += fixture.tags;
        total_bytes += fixture.canonical.len();
        let encode_ns = stats(&encode_by_fixture[index]);
        let decode_ns = stats(&decode_by_fixture[index]);
        let encode_median = encode_ns["median"].as_f64().unwrap();
        let decode_median = decode_ns["median"].as_f64().unwrap();
        let tags = fixture.tags.max(1) as f64;
        let bytes = fixture.canonical.len().max(1) as f64;
        fixture_json.push(json!({
            "name": fixture.name,
            "bytes": fixture.canonical.len(),
            "tags": fixture.tags,
            "tag_counts": fixture.counts,
            "encode_ns": encode_ns,
            "decode_ns": decode_ns,
            "encode_ns_per_tag": encode_median / tags,
            "encode_ns_per_byte": encode_median / bytes,
            "decode_ns_per_tag": decode_median / tags,
            "decode_ns_per_byte": decode_median / bytes,
        }));
    }
    let hash = expected_hash.expect("at least one repeat");
    let chunk = fixture_json
        .iter()
        .find(|entry| entry["name"] == "chunk_root")
        .expect("chunk_root fixture");
    let report = json!({
        "benchmark": "nbt_save_bench",
        "mode": if small { "small" } else { "normal" },
        "repeats": repeats,
        "iterations_per_sample": iterations,
        "fixtures": fixture_json,
        "totals": {
            "tags": total_tags,
            "bytes": total_bytes,
            "encode_ns": stats(&all_encode),
            "decode_ns": stats(&all_decode),
            "encode_ns_per_tag": stats(&all_encode.iter().map(|v| v / total_tags.max(1) as f64).collect::<Vec<_>>()),
            "encode_ns_per_byte": stats(&all_encode.iter().map(|v| v / total_bytes.max(1) as f64).collect::<Vec<_>>()),
            "decode_ns_per_tag": stats(&all_decode.iter().map(|v| v / total_tags.max(1) as f64).collect::<Vec<_>>()),
            "decode_ns_per_byte": stats(&all_decode.iter().map(|v| v / total_bytes.max(1) as f64).collect::<Vec<_>>()),
        },
        "ns_per_chunk_encode": chunk["encode_ns"]["median"],
        "ns_per_chunk_decode": chunk["decode_ns"]["median"],
        "output_hash_fnv1a64": format!("{hash:016x}"),
        "roundtrip_byte_identical": true,
        "legacy_fixture": "legacy_pre_1_18 (DataVersion 1343 shape: Level/Sections nibble arrays, Entities, TileEntities)",
    });
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "nbt_save_bench ({}) {} fixtures, {} tags, {} bytes, hash {:016x}",
            report["mode"],
            fixtures.len(),
            total_tags,
            total_bytes,
            hash
        );
        for entry in report["fixtures"].as_array().expect("fixtures") {
            println!(
                "{}: {} tags, {} bytes, encode {:.2} ns/tag, decode {:.2} ns/tag",
                entry["name"],
                entry["tags"],
                entry["bytes"],
                entry["encode_ns_per_tag"].as_f64().unwrap(),
                entry["decode_ns_per_tag"].as_f64().unwrap(),
            );
        }
        println!(
            "total encode {:.2} ns/tag, decode {:.2} ns/tag, chunk encode {:?} ns, chunk decode {:?} ns",
            report["totals"]["encode_ns_per_tag"]["median"],
            report["totals"]["decode_ns_per_tag"]["median"],
            report["ns_per_chunk_encode"],
            report["ns_per_chunk_decode"],
        );
    }
    Ok(())
}
