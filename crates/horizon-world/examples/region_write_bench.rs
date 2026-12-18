//! Run against a scratch directory on the filesystem to measure:
//! `cargo run --profile fast -p horizon-world --example region_write_bench -- <scratch-dir> [--small] [--repeats N]`.
//! Timings exclude fixture construction, fixture compression and hashing. The digest covers the whole published region.
//! Chunk records are deterministic but realistic-variety: section counts,
//! palette sizes and block-entity counts vary per chunk, with packed
//! `block_states` data and light arrays, instead of trivial xPos/zPos tags.
//! Every repeat must publish a byte-identical region (same sha256) or the
//! bench exits non-zero.
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    position::ChunkPos,
    version::DATA_VERSION,
};
use horizon_world::{
    compression::Compression,
    region::{ChunkRecord, RegionWriter},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, fs, io, path::PathBuf, time::Instant};

#[path = "support/bench_support.rs"]
mod bench_support;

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
    fn nibbles(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| (self.next() & 0xF) as u8).collect()
    }
    fn longs(&mut self, n: usize, bits: u32) -> Vec<i64> {
        if bits >= 64 {
            return (0..n).map(|_| self.next() as i64).collect();
        }
        let mask = (1u64 << bits) - 1;
        (0..n).map(|_| (self.next() & mask) as i64).collect()
    }
}

const BLOCK_NAMES: [&str; 8] = [
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:oak_log",
    "minecraft:sand",
    "minecraft:water",
    "minecraft:bedrock",
    "minecraft:iron_ore",
];

fn text(value: &str) -> Tag {
    Tag::String(value.into())
}

fn section(rng: &mut Rng, y: i32, dense: bool) -> Tag {
    let palette_len = if dense {
        16 + rng.below(24)
    } else {
        1 + rng.below(5)
    };
    let palette: Vec<Tag> = (0..palette_len)
        .map(|_| {
            Tag::compound([
                ("Name", text(BLOCK_NAMES[rng.below(8) as usize])),
                ("Properties", Tag::compound([("axis", text("y"))])),
            ])
        })
        .collect();
    let data = if dense {
        rng.longs(256, 15)
    } else {
        rng.longs(256, 64)
    };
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
            "biome_states",
            Tag::compound([
                (
                    "palette",
                    Tag::List(vec![Tag::compound([("Name", text("minecraft:plains"))])]),
                ),
                ("data", Tag::LongArray(rng.longs(64, 4))),
            ]),
        ),
        ("SkyLight", Tag::ByteArray(rng.nibbles(2048))),
        ("BlockLight", Tag::ByteArray(rng.nibbles(2048))),
    ])
}

fn chunk_tag(rng: &mut Rng, x: i32, z: i32, small: bool) -> NamedTag {
    let section_count = if small {
        2 + rng.below(5)
    } else {
        4 + rng.below(21)
    };
    let sections: Vec<Tag> = (0..section_count)
        .map(|i| section(rng, i as i32 - 4, i % 3 == 0))
        .collect();
    let block_entity_count = rng.below(if small { 8 } else { 40 });
    let block_entities: Vec<Tag> = (0..block_entity_count)
        .map(|i| {
            Tag::compound([
                ("x", Tag::Int(x * 16 + i as i32 % 16)),
                ("y", Tag::Int(64)),
                ("z", Tag::Int(z * 16 + i as i32 / 16)),
                ("id", text("minecraft:chest")),
                (
                    "Items",
                    Tag::List(
                        (0..rng.below(10))
                            .map(|slot| {
                                Tag::compound([
                                    ("Slot", Tag::Byte(slot as i8)),
                                    ("id", text("minecraft:diamond")),
                                    ("count", Tag::Int(1 + rng.below(64) as i32)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ])
        })
        .collect();
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("xPos", Tag::Int(x)),
            ("zPos", Tag::Int(z)),
            ("sections", Tag::List(sections)),
            (
                "Heightmaps",
                Tag::compound([
                    ("MOTION_BLOCKING", Tag::LongArray(rng.longs(37, 12))),
                    ("WORLD_SURFACE", Tag::LongArray(rng.longs(37, 12))),
                ]),
            ),
            ("block_entities", Tag::List(block_entities)),
            ("Status", text("minecraft:full")),
            ("lastUpdate", Tag::Long(123_456_789)),
            ("InhabitedTime", Tag::Long(42_000)),
        ]),
    }
}

fn main() -> io::Result<()> {
    let mut small = false;
    let mut repeats = 7usize;
    let mut directory: Option<PathBuf> = None;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--small") => small = true,
            Some("--repeats") => {
                let value = args
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "--repeats requires a positive integer",
                        )
                    })?;
                repeats = value;
            }
            Some("--help") | Some("-h") => {
                println!("Usage: region_write_bench <scratch-dir> [--small] [--repeats N]");
                return Ok(());
            }
            Some(other) if other.starts_with("--") => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unknown argument {other}"),
                ));
            }
            _ => {
                if directory.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unexpected extra argument",
                    ));
                }
                directory = Some(PathBuf::from(arg));
            }
        }
    }
    let directory = directory.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "expected a scratch directory")
    })?;
    let chunks: usize = if small { 64 } else { 512 };
    // Fixture construction and compression are outside every timed region.
    let mut compressed_bytes = 0usize;
    let mut uncompressed_bytes = 0usize;
    let records = (0..chunks as i32)
        .map(|i| {
            let x = i % 32;
            let z = i / 32;
            let mut rng =
                Rng(0x9E37_79B9_7F4A_7C15 ^ (i as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
            let tag = chunk_tag(&mut rng, x, z, small);
            uncompressed_bytes += horizon_core::nbt::write_named(&tag, Limits::saved())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
                .len();
            let record =
                ChunkRecord::from_nbt(&tag, Compression::Zlib, i as u32 + 1, Limits::saved())?;
            compressed_bytes += record.compressed.len();
            Ok((ChunkPos::new(x, z), record))
        })
        .collect::<io::Result<Vec<_>>>()?;

    let mut write_samples = Vec::with_capacity(repeats);
    let mut finish_samples = Vec::with_capacity(repeats);
    let mut total_samples = Vec::with_capacity(repeats);
    let mut sha256: Option<String> = None;
    for repeat in 0..repeats {
        let subdir = directory.join(format!("repeat{repeat}"));
        fs::create_dir_all(&subdir)?;
        let path = subdir.join("r.0.0.mca");
        let started = Instant::now();
        let mut writer = RegionWriter::create(&path)?;
        let write_started = Instant::now();
        for (pos, record) in &records {
            writer.write(*pos, record)?;
        }
        let finish_started = Instant::now();
        writer.finish()?;
        let ended = Instant::now();

        let digest = format!("{:x}", Sha256::digest(fs::read(&path)?));
        match &sha256 {
            None => sha256 = Some(digest),
            Some(expected) if *expected != digest => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("region sha256 differs on repeat {repeat}: {digest} != {expected}"),
                ));
            }
            _ => {}
        }
        fs::remove_file(&path)?;
        fs::remove_dir(&subdir)?;
        write_samples.push(finish_started.duration_since(write_started).as_nanos() as f64);
        finish_samples.push(ended.duration_since(finish_started).as_nanos() as f64);
        total_samples.push(ended.duration_since(started).as_nanos() as f64);
    }
    let sha256 = sha256.expect("at least one repeat");
    let write_stats = bench_support::stats(&write_samples);
    let finish_stats = bench_support::stats(&finish_samples);
    let total_stats = bench_support::stats(&total_samples);
    println!(
        "{}",
        json!({
            "chunks": chunks,
            "ns_per_chunk": (write_stats["median"].as_f64().unwrap() / chunks as f64) as u128,
            "finish_ns": finish_stats["median"].as_f64().unwrap() as u128,
            "total_ns": total_stats["median"].as_f64().unwrap() as u128,
            "sha256": sha256,
            "mode": if small { "small" } else { "normal" },
            "repeats": repeats,
            "compressed_bytes": compressed_bytes,
            "uncompressed_bytes": uncompressed_bytes,
            "write_ns_stats": write_stats,
            "ns_per_chunk_stats": {
                "median": write_stats["median"].as_f64().unwrap() / chunks as f64,
                "mad": write_stats["mad"].as_f64().unwrap() / chunks as f64,
            },
            "finish_ns_stats": finish_stats,
            "total_ns_stats": total_stats,
        })
    );
    Ok(())
}
