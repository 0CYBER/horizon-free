//! Run against a scratch directory on the filesystem to measure region
//! reading: `cargo run --profile fast -p horizon-world --example
//! region_read_bench -- <scratch-dir> [--small] [--repeats N] [--json]`.
//! The fixture region is written with `RegionWriter` (the write bench's
//! path) outside every timed region. Phases timed separately: header scan
//! (`RegionHeader::read`), record read (`RegionHeader::read_chunk`),
//! decompress + NBT parse (`ChunkRecord::nbt`), and the full
//! read-decompress-parse path. Every repeat must decode to the same bytes
//! (sha256 of the re-encoded tags) or the bench exits non-zero.
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    position::ChunkPos,
    version::DATA_VERSION,
};
use horizon_world::{
    compression::Compression,
    region::{ChunkRecord, RegionHeader, RegionWriter},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{env, fs, hint::black_box, io, path::PathBuf, time::Instant};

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

fn compression_for(index: i32) -> Compression {
    if index % 16 == 15 {
        Compression::None
    } else if index % 8 == 7 {
        Compression::Gzip
    } else {
        Compression::Zlib
    }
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
    Tag::compound([
        ("Y", Tag::Byte(y as i8)),
        (
            "block_states",
            Tag::compound([
                ("palette", Tag::List(palette)),
                (
                    "data",
                    Tag::LongArray(rng.longs(256, if dense { 15 } else { 64 })),
                ),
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
    let block_entities: Vec<Tag> = (0..rng.below(if small { 8 } else { 40 }))
        .map(|i| {
            Tag::compound([
                ("x", Tag::Int(x * 16 + i as i32 % 16)),
                ("y", Tag::Int(64)),
                ("z", Tag::Int(z * 16 + i as i32 / 16)),
                ("id", text("minecraft:chest")),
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
                Tag::compound([("MOTION_BLOCKING", Tag::LongArray(rng.longs(37, 12)))]),
            ),
            ("block_entities", Tag::List(block_entities)),
            ("Status", text("minecraft:full")),
        ]),
    }
}

fn per_chunk_stats(samples_ns: &[f64], chunks: usize) -> serde_json::Value {
    let scaled: Vec<f64> = samples_ns.iter().map(|ns| ns / chunks as f64).collect();
    bench_support::stats(&scaled)
}

fn main() -> io::Result<()> {
    let mut small = false;
    let mut as_json = false;
    let mut repeats = 7usize;
    let mut directory: Option<PathBuf> = None;
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--small") => small = true,
            Some("--json") => as_json = true,
            Some("--repeats") => {
                repeats = args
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
            }
            Some("--help") | Some("-h") => {
                println!("Usage: region_read_bench <scratch-dir> [--small] [--repeats N] [--json]");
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
    let chunks = if small { 64usize } else { 512usize };
    let positions: Vec<ChunkPos> = (0..chunks as i32)
        .map(|i| ChunkPos::new(i % 32, i / 32))
        .collect();

    // Fixture region, written untimed through the RegionWriter path.
    fs::create_dir_all(&directory)?;
    let path = directory.join("r.0.0.mca");
    let mut compressed_bytes = 0usize;
    {
        let mut writer = RegionWriter::create(&path)?;
        for (index, pos) in positions.iter().enumerate() {
            let i = index as i32;
            let mut rng =
                Rng(0x9E37_79B9_7F4A_7C15 ^ (i as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
            let tag = chunk_tag(&mut rng, pos.x, pos.z, small);
            let record =
                ChunkRecord::from_nbt(&tag, compression_for(i), i as u32 + 1, Limits::saved())?;
            compressed_bytes += record.compressed.len();
            writer.write(*pos, &record)?;
        }
        writer.finish()?;
    }
    let region_bytes = fs::metadata(&path)?.len();
    let region_sha256 = format!("{:x}", Sha256::digest(fs::read(&path)?));
    let header = RegionHeader::read(&path)?;
    let limits = Limits::saved();

    let header_iters = 200usize;
    let mut header_samples = Vec::with_capacity(repeats);
    let mut record_samples = Vec::with_capacity(repeats);
    let mut decode_samples = Vec::with_capacity(repeats);
    let mut full_samples = Vec::with_capacity(repeats);
    let mut decoded_sha256: Option<String> = None;
    for repeat in 0..repeats {
        // Oracle pass (untimed): decode every chunk, verify its position,
        // re-encode, and hash; repeats must agree.
        let mut hasher = Sha256::new();
        for pos in &positions {
            let record = header.read_chunk(*pos)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "fixture chunk missing")
            })?;
            let tag = record.nbt(limits)?;
            if tag.tag.get("xPos") != Some(&Tag::Int(pos.x))
                || tag.tag.get("zPos") != Some(&Tag::Int(pos.z))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "decoded chunk position mismatch",
                ));
            }
            let bytes = horizon_core::nbt::write_named(&tag, limits)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            hasher.update(&bytes);
        }
        let digest = format!("{:x}", hasher.finalize());
        match &decoded_sha256 {
            None => decoded_sha256 = Some(digest),
            Some(expected) if *expected != digest => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("decoded sha256 differs on repeat {repeat}"),
                ));
            }
            _ => {}
        }

        let started = Instant::now();
        for _ in 0..header_iters {
            black_box(
                RegionHeader::read(&path)?
                    .timestamp(positions[0])
                    .unwrap_or(0),
            );
        }
        header_samples.push(started.elapsed().as_nanos() as f64 / header_iters as f64);

        let started = Instant::now();
        let mut records: Vec<ChunkRecord> = Vec::with_capacity(positions.len());
        for pos in &positions {
            records.push(header.read_chunk(*pos)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "fixture chunk missing")
            })?);
        }
        record_samples.push(started.elapsed().as_nanos() as f64);
        black_box(
            records
                .iter()
                .map(|record| record.compressed.len())
                .sum::<usize>(),
        );

        let started = Instant::now();
        let mut decoded: Vec<NamedTag> = Vec::with_capacity(records.len());
        for record in &records {
            decoded.push(record.nbt(limits)?);
        }
        decode_samples.push(started.elapsed().as_nanos() as f64);
        black_box(decoded.len());
        drop(decoded);
        drop(records);

        let started = Instant::now();
        let mut full_decoded: Vec<NamedTag> = Vec::with_capacity(positions.len());
        for pos in &positions {
            let record = header.read_chunk(*pos)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "fixture chunk missing")
            })?;
            full_decoded.push(record.nbt(limits)?);
        }
        full_samples.push(started.elapsed().as_nanos() as f64);
        black_box(full_decoded.len());
        drop(full_decoded);
    }
    let decoded_sha256 = decoded_sha256.expect("at least one repeat");
    fs::remove_file(&path)?;

    let header_stats = bench_support::stats(&header_samples);
    let report = json!({
        "benchmark": "region_read_bench",
        "mode": if small { "small" } else { "normal" },
        "repeats": repeats,
        "chunks": chunks,
        "region_bytes": region_bytes,
        "compressed_bytes": compressed_bytes,
        "header_ns": header_stats,
        "read_record_ns_per_chunk": per_chunk_stats(&record_samples, chunks),
        "decode_nbt_ns_per_chunk": per_chunk_stats(&decode_samples, chunks),
        "full_ns_per_chunk": per_chunk_stats(&full_samples, chunks),
        "region_sha256": region_sha256,
        "decoded_sha256": decoded_sha256,
    });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "region_read_bench ({}) {} chunks, {} region bytes, header {:.2} ns/scan, read {:.2} ns/chunk, decode {:.2} ns/chunk, full {:.2} ns/chunk",
            report["mode"],
            chunks,
            region_bytes,
            header_stats["median"].as_f64().unwrap(),
            report["read_record_ns_per_chunk"]["median"]
                .as_f64()
                .unwrap(),
            report["decode_nbt_ns_per_chunk"]["median"]
                .as_f64()
                .unwrap(),
            report["full_ns_per_chunk"]["median"].as_f64().unwrap(),
        );
        println!("region sha256 {region_sha256}");
        println!("decoded sha256 {decoded_sha256}");
    }
    Ok(())
}
