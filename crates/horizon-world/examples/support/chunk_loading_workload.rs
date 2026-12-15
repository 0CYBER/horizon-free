//! Deterministic synthetic fixtures and timed phases for `chunk_loading_bench`.
//!
//! Phase separation follows the public APIs actually available:
//! * region read: `RegionFile::open` + `RegionFile::read` (records only);
//! * decompress alone IS separable here: `Compression::decode` is public, so
//!   `decompress_alone` times it without any file I/O. The fused production
//!   entry `ChunkRecord::nbt` (decode + parse in one call) is timed separately
//!   as `record_nbt_fused_decode_plus_parse`;
//! * NBT parse alone: `horizon_core::nbt::read_named` over the pre-decompressed
//!   bytes;
//! * palette/section unpack: `BlockSection::from_nbt` (which internally does
//!   `PalettedContainer::from_nbt` for `block_states`, resolves palette entries
//!   against a synthetic in-code `BlockRegistry`, and installs the resident
//!   section), then `get` on every cell into the hash; biomes go through
//!   `PalettedContainer::from_nbt(.., 64, 1)` + `get` on every cell;
//! * light unpack has NO public unpack API in horizon-world: saved light is a
//!   raw 2048-byte nibble `ByteArray` per section, so `light_nibble_unpack`
//!   is bench-local (even index = low nibble) and is labelled as such.
//!
//! Hashes (all SHA-256 hex, computed over fixture order): payload = compressed
//! record bytes + timestamps; decompressed = decoded NBT bytes; blocks_biomes
//! = section Y, every resident block-state id (u32 LE), every biome tag;
//! light = every unpacked nibble of BlockLight then SkyLight per section;
//! loaded_state = sha256(blocks_biomes_hex + ":" + light_hex). Every hash is
//! computed twice in-process (setup pass and an independent second pass, plus
//! a verified warmup per timed phase) and a mismatch exits non-zero.

use super::bench_support::stats;
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    position::ChunkPos,
};
use horizon_world::{
    DATA_VERSION,
    chunk::{BlockSection, PalettedContainer},
    compression::Compression,
    region::{ChunkRecord, RegionFile, RegionWriter},
    registry::BlockRegistry,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    hint::black_box,
    io,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Config {
    pub scratch: PathBuf,
    pub seed: u64,
    pub chunks: usize,
    pub repeats: usize,
    /// `Some(None)` = `--json` to stdout, `Some(Some(p))` = write to `p`.
    pub json: Option<Option<PathBuf>>,
    pub small_seconds: Option<f64>,
}

const SECTIONS: usize = 24;
const BLOCK_CELLS: usize = 4096;
const BIOME_CELLS: usize = 64;
const LIGHT_BYTES: usize = 2048;
const BIG_PALETTE: usize = 256;
const LIMITS_BYTES: usize = 32 << 20;

const BASE_BLOCKS: [&str; 6] = [
    "minecraft:air",
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:sand",
    "minecraft:bedrock",
];
const BIOME_NAMES: [&str; 16] = [
    "minecraft:plains",
    "minecraft:forest",
    "minecraft:desert",
    "minecraft:ocean",
    "minecraft:taiga",
    "minecraft:savanna",
    "minecraft:jungle",
    "minecraft:river",
    "minecraft:beach",
    "minecraft:birch_forest",
    "minecraft:dark_forest",
    "minecraft:swamp",
    "minecraft:snowy_plains",
    "minecraft:stony_peaks",
    "minecraft:meadow",
    "minecraft:badlands",
];

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pattern {
    UniformAir,
    UniformStone,
    RandomBig,
    Terrain,
    MixedBiomeBlocks,
    Checker2,
    MixedStack,
}
#[derive(Clone, Copy)]
enum BiomeKind {
    Single,
    Mixed8,
    Terrain2,
    Mixed16,
}
#[derive(Clone, Copy)]
enum LightKind {
    Zero,
    Fifteen,
    Gradient,
}
struct ClassSpec {
    name: &'static str,
    pattern: Pattern,
    biomes: BiomeKind,
    light: LightKind,
}
fn class_specs() -> Vec<ClassSpec> {
    vec![
        ClassSpec {
            name: "air_single_empty24",
            pattern: Pattern::UniformAir,
            biomes: BiomeKind::Single,
            light: LightKind::Zero,
        },
        ClassSpec {
            name: "stone_single_full24",
            pattern: Pattern::UniformStone,
            biomes: BiomeKind::Single,
            light: LightKind::Fifteen,
        },
        ClassSpec {
            name: "checkerboard_bigpalette",
            pattern: Pattern::RandomBig,
            biomes: BiomeKind::Mixed8,
            light: LightKind::Gradient,
        },
        ClassSpec {
            name: "terrain_gradient",
            pattern: Pattern::Terrain,
            biomes: BiomeKind::Terrain2,
            light: LightKind::Gradient,
        },
        ClassSpec {
            name: "mixed_biomes",
            pattern: Pattern::MixedBiomeBlocks,
            biomes: BiomeKind::Mixed16,
            light: LightKind::Zero,
        },
        ClassSpec {
            name: "stack_full24",
            pattern: Pattern::Checker2,
            biomes: BiomeKind::Single,
            light: LightKind::Fifteen,
        },
        ClassSpec {
            name: "stack_mixed24",
            pattern: Pattern::MixedStack,
            biomes: BiomeKind::Terrain2,
            light: LightKind::Gradient,
        },
        ClassSpec {
            name: "light_zero_terrain",
            pattern: Pattern::Terrain,
            biomes: BiomeKind::Terrain2,
            light: LightKind::Zero,
        },
        ClassSpec {
            name: "light_15_terrain",
            pattern: Pattern::Terrain,
            biomes: BiomeKind::Terrain2,
            light: LightKind::Fifteen,
        },
    ]
}

fn named_state(name: &str) -> Tag {
    Tag::compound([("id", Tag::String(name.into()))])
}
fn bench_state(i: usize) -> Tag {
    Tag::compound([
        (
            "id",
            Tag::String(format!("bench:block_{}", i / 4).as_str().into()),
        ),
        (
            "properties",
            Tag::compound([
                (
                    "facing",
                    Tag::String(["north", "south", "east", "west"][i % 4].into()),
                ),
                ("waterlogged", Tag::String("false".into())),
            ]),
        ),
    ])
}
/// Every block-state tag the fixtures can name, in registry-id order.
fn all_state_tags() -> Vec<Tag> {
    let mut tags: Vec<Tag> = BASE_BLOCKS.iter().map(|n| named_state(n)).collect();
    tags.extend((0..BIG_PALETTE).map(bench_state));
    tags
}
fn build_registry() -> io::Result<BlockRegistry> {
    let states = all_state_tags();
    let mut defaults: Vec<(String, Tag)> = BASE_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, n)| ((*n).to_owned(), Tag::Int(i as i32)))
        .collect();
    for k in 0..BIG_PALETTE / 4 {
        defaults.push((
            format!("bench:block_{k}"),
            Tag::Int((BASE_BLOCKS.len() + k * 4) as i32),
        ));
    }
    let root = Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(states)),
        (
            "defaults",
            Tag::Compound(
                defaults
                    .into_iter()
                    .map(|(k, v)| (k.as_str().into(), v))
                    .collect(),
            ),
        ),
    ]);
    BlockRegistry::from_nbt(&root)
}

/// A paletted-container tag: `palette` in first-use order plus packed `data`
/// (words never share bits across a word boundary, as `PackedStorage` lays
/// them out). A one-entry palette has no `data`, as vanilla writes it.
fn container_tag(palette: Vec<Tag>, cells: &[u32], min_bits: u32) -> Tag {
    if palette.len() == 1 {
        return Tag::compound([("palette", Tag::List(palette))]);
    }
    let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(min_bits) as usize;
    let per_word = 64 / bits;
    let words = cells
        .chunks(per_word)
        .map(|chunk| {
            chunk
                .iter()
                .enumerate()
                .fold(0u64, |w, (i, &id)| w | ((id as u64) << (bits * i))) as i64
        })
        .collect();
    Tag::compound([
        ("palette", Tag::List(palette)),
        ("data", Tag::LongArray(words)),
    ])
}

fn cell_xyz(i: usize) -> (usize, usize, usize) {
    (i & 15, (i >> 4) & 15, (i >> 8) & 15) // (x, z, y-local)
}

fn pattern_cells(
    pattern: Pattern,
    section: usize,
    chunk_seed: u64,
    heights: &[[i32; 16]; 16],
    pool: &[Tag],
) -> (Vec<Tag>, Vec<u32>) {
    match pattern {
        Pattern::UniformAir => (vec![pool[0].clone()], vec![0; BLOCK_CELLS]),
        Pattern::UniformStone => (vec![pool[1].clone()], vec![0; BLOCK_CELLS]),
        Pattern::RandomBig => {
            let mut rng = Rng(chunk_seed ^ (section as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let cells = (0..BLOCK_CELLS)
                .map(|_| (rng.next() % BIG_PALETTE as u64) as u32)
                .collect();
            (pool[BASE_BLOCKS.len()..].to_vec(), cells)
        }
        Pattern::Checker2 => {
            let cells = (0..BLOCK_CELLS).map(|i| {
                let (x, z, y) = cell_xyz(i);
                ((x + y + z) % 2) as u32
            });
            (vec![pool[1].clone(), pool[2].clone()], cells.collect())
        }
        Pattern::MixedStack if section.is_multiple_of(2) => {
            (vec![pool[0].clone()], vec![0; BLOCK_CELLS])
        }
        Pattern::MixedStack | Pattern::MixedBiomeBlocks => {
            let cells = (0..BLOCK_CELLS).map(|i| {
                let (_, _, y) = cell_xyz(i);
                if y < 8 { 1 } else { 2 }
            });
            (
                vec![pool[0].clone(), pool[1].clone(), pool[2].clone()],
                cells.collect(),
            )
        }
        Pattern::Terrain => {
            // palette: 0 air, 1 grass_block, 2 dirt, 3 stone, 4 bedrock
            let cells = (0..BLOCK_CELLS).map(|i| {
                let (x, z, y) = cell_xyz(i);
                let gy = -64 + (section as i32 - 4) * 16 + y as i32;
                let surf = heights[z][x];
                if gy == -64 {
                    4
                } else if gy < surf - 3 {
                    3
                } else if gy < surf {
                    2
                } else if gy == surf {
                    1
                } else {
                    0
                }
            });
            (
                vec![
                    pool[0].clone(),
                    pool[3].clone(),
                    pool[2].clone(),
                    pool[1].clone(),
                    pool[5].clone(),
                ],
                cells.collect(),
            )
        }
    }
}

fn biome_cells(kind: BiomeKind) -> (Vec<Tag>, Vec<u32>) {
    let tag = |i: usize| Tag::String(BIOME_NAMES[i].into());
    match kind {
        BiomeKind::Single => (vec![tag(0)], vec![0; BIOME_CELLS]),
        BiomeKind::Mixed8 => {
            let cells = (0..BIOME_CELLS).map(|i| {
                let (bx, bz, by) = (i & 3, (i >> 2) & 3, (i >> 4) & 3);
                ((bx + 4 * bz + 16 * by) % 8) as u32
            });
            ((0..8).map(tag).collect(), cells.collect())
        }
        BiomeKind::Terrain2 => {
            let cells = (0..BIOME_CELLS).map(|i| if i & 3 < 2 { 0 } else { 1 });
            (vec![tag(0), tag(1)], cells.collect())
        }
        BiomeKind::Mixed16 => {
            let cells = (0..BIOME_CELLS).map(|i| {
                let (bx, bz, _) = (i & 3, (i >> 2) & 3, (i >> 4) & 3);
                (bx + 4 * bz) as u32
            });
            ((0..16).map(tag).collect(), cells.collect())
        }
    }
}

fn pack_nibbles(nibbles: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; LIGHT_BYTES];
    for (p, &v) in nibbles.iter().enumerate() {
        if p.is_multiple_of(2) {
            bytes[p / 2] |= v & 15;
        } else {
            bytes[p / 2] |= (v & 15) << 4;
        }
    }
    bytes
}

fn light_nibbles(
    kind: LightKind,
    pattern: Pattern,
    section: usize,
    heights: &[[i32; 16]; 16],
) -> Vec<u8> {
    match kind {
        LightKind::Zero => vec![0; BLOCK_CELLS],
        LightKind::Fifteen => vec![15; BLOCK_CELLS],
        LightKind::Gradient => (0..BLOCK_CELLS)
            .map(|i| {
                let (x, z, y) = cell_xyz(i);
                if pattern == Pattern::Terrain {
                    let gy = -64 + (section as i32 - 4) * 16 + y as i32;
                    let surf = heights[z][x];
                    if gy > surf {
                        15
                    } else {
                        (15 - (surf - gy) / 8).clamp(0, 15) as u8
                    }
                } else {
                    ((x + 2 * y + 3 * z) % 16) as u8
                }
            })
            .collect(),
    }
}

fn build_chunk(
    spec: &ClassSpec,
    chunk_idx: usize,
    pos: ChunkPos,
    seed: u64,
    pool: &[Tag],
) -> NamedTag {
    let chunk_seed = seed ^ (chunk_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut heights = [[0i32; 16]; 16];
    for (z, row) in heights.iter_mut().enumerate() {
        for (x, h) in row.iter_mut().enumerate() {
            *h = -16 + ((x * 7 + z * 13 + (chunk_seed % 64) as usize) % 64) as i32;
        }
    }
    let sections = (0..SECTIONS)
        .map(|s| {
            let (palette, cells) = pattern_cells(spec.pattern, s, chunk_seed, &heights, pool);
            let (bpalette, bcells) = biome_cells(spec.biomes);
            let nibbles = light_nibbles(spec.light, spec.pattern, s, &heights);
            let light = pack_nibbles(&nibbles);
            Tag::compound([
                ("Y", Tag::Byte((s as i32 - 4) as i8)),
                ("block_states", container_tag(palette, &cells, 4)),
                ("biomes", container_tag(bpalette, &bcells, 1)),
                ("BlockLight", Tag::ByteArray(light.clone())),
                ("SkyLight", Tag::ByteArray(light)),
            ])
        })
        .collect();
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("xPos", Tag::Int(pos.x)),
            ("zPos", Tag::Int(pos.z)),
            ("Status", Tag::String("minecraft:full".into())),
            ("sections", Tag::List(sections)),
        ]),
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}
fn hex(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}
fn digest_hex(h: Sha256) -> String {
    format!("{:x}", h.finalize())
}
fn feed_tag(h: &mut Sha256, tag: &Tag) {
    h.update([tag.id()]);
    match tag {
        Tag::End => {}
        Tag::Byte(v) => h.update(v.to_le_bytes()),
        Tag::Short(v) => h.update(v.to_le_bytes()),
        Tag::Int(v) => h.update(v.to_le_bytes()),
        Tag::Long(v) => h.update(v.to_le_bytes()),
        Tag::Float(v) => h.update(v.to_le_bytes()),
        Tag::Double(v) => h.update(v.to_le_bytes()),
        Tag::ByteArray(v) => {
            h.update((v.len() as u64).to_le_bytes());
            h.update(v);
        }
        Tag::String(s) => {
            h.update((s.0.len() as u64).to_le_bytes());
            for u in &s.0 {
                h.update(u.to_le_bytes());
            }
        }
        Tag::List(v) => {
            h.update((v.len() as u64).to_le_bytes());
            for t in v {
                feed_tag(h, t);
            }
        }
        Tag::Compound(m) => {
            h.update((m.len() as u64).to_le_bytes());
            for (k, v) in m {
                h.update((k.0.len() as u64).to_le_bytes());
                for u in &k.0 {
                    h.update(u.to_le_bytes());
                }
                feed_tag(h, v);
            }
        }
        Tag::IntArray(v) => {
            h.update((v.len() as u64).to_le_bytes());
            for x in v {
                h.update(x.to_le_bytes());
            }
        }
        Tag::LongArray(v) => {
            h.update((v.len() as u64).to_le_bytes());
            for x in v {
                h.update(x.to_le_bytes());
            }
        }
    }
}

fn sections_of(root: &NamedTag) -> io::Result<&Vec<Tag>> {
    match root.tag.get("sections") {
        Some(Tag::List(sections)) => Ok(sections),
        _ => Err(invalid("chunk sections missing")),
    }
}
fn hash_blocks_biomes_root(
    h: &mut Sha256,
    root: &NamedTag,
    registry: &BlockRegistry,
) -> io::Result<()> {
    for section in sections_of(root)? {
        if let Some(Tag::Byte(y)) = section.get("Y") {
            h.update([*y as u8]);
        }
        let blocks = section
            .get("block_states")
            .ok_or_else(|| invalid("section block_states missing"))?;
        let resident = BlockSection::from_nbt(blocks, registry)?;
        for i in 0..BLOCK_CELLS {
            h.update(resident.get(i)?.0.to_le_bytes());
        }
        let biomes = section
            .get("biomes")
            .ok_or_else(|| invalid("section biomes missing"))?;
        let container = PalettedContainer::from_nbt(biomes, BIOME_CELLS, 1)?;
        for i in 0..BIOME_CELLS {
            feed_tag(h, container.get(i)?);
        }
    }
    Ok(())
}
fn hash_light_root(h: &mut Sha256, root: &NamedTag) -> io::Result<()> {
    let zeros = [0u8; BLOCK_CELLS];
    for section in sections_of(root)? {
        for key in ["BlockLight", "SkyLight"] {
            match section.get(key) {
                Some(Tag::ByteArray(bytes)) => {
                    let mut nibbles = vec![0u8; BLOCK_CELLS];
                    for (p, nibble) in nibbles.iter_mut().enumerate() {
                        let b = bytes.get(p / 2).copied().unwrap_or(0);
                        *nibble = if p.is_multiple_of(2) { b & 15 } else { b >> 4 };
                    }
                    h.update(&nibbles);
                }
                _ => h.update(zeros),
            }
        }
    }
    Ok(())
}
fn blocks_biomes_hash(roots: &[NamedTag], registry: &BlockRegistry) -> io::Result<String> {
    let mut h = Sha256::new();
    for root in roots {
        hash_blocks_biomes_root(&mut h, root, registry)?;
    }
    Ok(digest_hex(h))
}
fn light_hash(roots: &[NamedTag]) -> io::Result<String> {
    let mut h = Sha256::new();
    for root in roots {
        hash_light_root(&mut h, root)?;
    }
    Ok(digest_hex(h))
}
fn payload_hash(records: &[ChunkRecord]) -> String {
    let mut h = Sha256::new();
    for r in records {
        h.update((r.compressed.len() as u64).to_le_bytes());
        h.update(&r.compressed);
        h.update(r.timestamp.to_le_bytes());
    }
    digest_hex(h)
}
fn decompressed_hash(parts: &[Vec<u8>]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p);
    }
    digest_hex(h)
}
fn read_records(path: &Path, positions: &[ChunkPos]) -> io::Result<Vec<ChunkRecord>> {
    let mut region = RegionFile::open(path)?;
    positions
        .iter()
        .map(|&pos| {
            region
                .read(pos)?
                .ok_or_else(|| invalid("chunk missing in region"))
        })
        .collect()
}
fn full_load_hash(
    path: &Path,
    positions: &[ChunkPos],
    registry: &BlockRegistry,
) -> io::Result<String> {
    let mut h = Sha256::new();
    let mut region = RegionFile::open(path)?;
    for &pos in positions {
        let record = region
            .read(pos)?
            .ok_or_else(|| invalid("chunk missing in region"))?;
        let bytes = record
            .compression
            .decode(&record.compressed, LIMITS_BYTES)?;
        let (root, _) = horizon_core::nbt::read_named(&bytes, Limits::saved())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        hash_blocks_biomes_root(&mut h, &root, registry)?;
        hash_light_root(&mut h, &root)?;
        black_box(&root);
    }
    Ok(digest_hex(h))
}

struct Fixture {
    name: &'static str,
    positions: Vec<ChunkPos>,
    region_path: PathBuf,
    records: Vec<ChunkRecord>,
    decompressed: Vec<Vec<u8>>,
    parsed: Vec<NamedTag>,
    payload_sha256: String,
    decompressed_sha256: String,
    blocks_biomes_sha256: String,
    light_sha256: String,
    loaded_state_sha256: String,
    full_load_sha256: String,
    payload_bytes: usize,
    decompressed_bytes: usize,
}

fn build_fixture(
    spec: &ClassSpec,
    class_idx: usize,
    chunks: usize,
    fixtures_dir: &Path,
    seed: u64,
    registry: &BlockRegistry,
    pool: &[Tag],
) -> io::Result<Fixture> {
    let positions: Vec<ChunkPos> = (0..chunks)
        .map(|i| ChunkPos::new(class_idx as i32 * 32 + (i % 32) as i32, (i / 32) as i32))
        .collect();
    let roots: Vec<NamedTag> = positions
        .iter()
        .enumerate()
        .map(|(i, &pos)| build_chunk(spec, i, pos, seed, pool))
        .collect();
    let records: Vec<ChunkRecord> = roots
        .iter()
        .enumerate()
        .map(|(i, root)| {
            ChunkRecord::from_nbt(
                root,
                Compression::Zlib,
                1_700_000_000 + i as u32,
                Limits::saved(),
            )
        })
        .collect::<io::Result<_>>()?;
    let decompressed: Vec<Vec<u8>> = records
        .iter()
        .map(|r| r.compression.decode(&r.compressed, LIMITS_BYTES))
        .collect::<io::Result<_>>()?;
    let parsed: Vec<NamedTag> = decompressed
        .iter()
        .map(|b| {
            horizon_core::nbt::read_named(b, Limits::saved())
                .map(|(root, _)| root)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
        })
        .collect::<io::Result<_>>()?;
    if parsed != roots {
        return Err(invalid("fixture NBT roundtrip mismatch"));
    }
    // `fixtures_dir` is a bench-owned directory created uniquely for this
    // run (see `reserve_fixture_dir`), so the region file cannot already
    // exist and nothing the caller had is deleted or overwritten.
    let region_path = fixtures_dir.join(format!("r.{class_idx}.0.mca"));
    {
        let mut writer = RegionWriter::create(&region_path)?;
        for (pos, record) in positions.iter().zip(&records) {
            writer.write(*pos, record)?;
        }
        writer.finish()?;
    }
    let blocks_biomes_sha256 = blocks_biomes_hash(&parsed, registry)?;
    let light_sha256 = light_hash(&parsed)?;
    let loaded_state_sha256 = hex(format!("{blocks_biomes_sha256}:{light_sha256}"));
    let fx = Fixture {
        name: spec.name,
        payload_bytes: records.iter().map(|r| r.compressed.len()).sum(),
        decompressed_bytes: decompressed.iter().map(Vec::len).sum(),
        payload_sha256: payload_hash(&records),
        decompressed_sha256: decompressed_hash(&decompressed),
        full_load_sha256: full_load_hash(&region_path, &positions, registry)?,
        blocks_biomes_sha256,
        light_sha256,
        loaded_state_sha256,
        positions,
        region_path,
        records,
        decompressed,
        parsed,
    };
    // Hash twice in-process: an independent second pass from the region file.
    let records2 = read_records(&fx.region_path, &fx.positions)?;
    if payload_hash(&records2) != fx.payload_sha256 {
        return Err(invalid("payload hash mismatch on second pass"));
    }
    let decompressed2: Vec<Vec<u8>> = records2
        .iter()
        .map(|r| r.compression.decode(&r.compressed, LIMITS_BYTES))
        .collect::<io::Result<_>>()?;
    if decompressed_hash(&decompressed2) != fx.decompressed_sha256 {
        return Err(invalid("decompressed hash mismatch on second pass"));
    }
    let parsed2: Vec<NamedTag> = decompressed2
        .iter()
        .map(|b| {
            horizon_core::nbt::read_named(b, Limits::saved())
                .map(|(root, _)| root)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
        })
        .collect::<io::Result<_>>()?;
    if blocks_biomes_hash(&parsed2, registry)? != fx.blocks_biomes_sha256
        || light_hash(&parsed2)? != fx.light_sha256
        || full_load_hash(&fx.region_path, &fx.positions, registry)? != fx.full_load_sha256
    {
        return Err(invalid("loaded-state hash mismatch on second pass"));
    }
    Ok(fx)
}

/// Warmup (untimed, hash already verified by the caller) then `repeats`
/// timed samples of `f`, in ns per chunk. `f` returns a cheap checksum.
fn samples<F>(chunks: usize, repeats: usize, mut f: F) -> io::Result<Vec<f64>>
where
    F: FnMut() -> io::Result<u64>,
{
    black_box(f()?);
    let mut out = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let timer = Instant::now();
        black_box(f()?);
        out.push(timer.elapsed().as_secs_f64() * 1e9 / chunks as f64);
    }
    Ok(out)
}

fn work_region_read(fx: &Fixture) -> io::Result<(Vec<ChunkRecord>, u64)> {
    let records = read_records(&fx.region_path, &fx.positions)?;
    let checksum = records
        .iter()
        .map(|r| r.compressed.len() as u64 + r.timestamp as u64)
        .sum();
    Ok((records, checksum))
}
fn work_decompress(fx: &Fixture) -> io::Result<(Vec<Vec<u8>>, u64)> {
    let parts: Vec<Vec<u8>> = fx
        .records
        .iter()
        .map(|r| r.compression.decode(&r.compressed, LIMITS_BYTES))
        .collect::<io::Result<_>>()?;
    let total = parts.iter().map(Vec::len).sum::<usize>() as u64;
    Ok((parts, total))
}
fn work_read_decompress(fx: &Fixture) -> io::Result<(Vec<Vec<u8>>, u64)> {
    let records = read_records(&fx.region_path, &fx.positions)?;
    let parts: Vec<Vec<u8>> = records
        .iter()
        .map(|r| r.compression.decode(&r.compressed, LIMITS_BYTES))
        .collect::<io::Result<_>>()?;
    let total = parts.iter().map(Vec::len).sum::<usize>() as u64;
    Ok((parts, total))
}
fn work_nbt_parse(fx: &Fixture) -> io::Result<(Vec<NamedTag>, u64)> {
    let roots: Vec<NamedTag> = fx
        .decompressed
        .iter()
        .map(|b| {
            horizon_core::nbt::read_named(b, Limits::saved())
                .map(|(root, _)| root)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
        })
        .collect::<io::Result<_>>()?;
    let sections: u64 = roots
        .iter()
        .map(|r| sections_of(r).map_or(0, Vec::len) as u64)
        .sum();
    Ok((roots, sections))
}
fn work_record_nbt_fused(fx: &Fixture) -> io::Result<(Vec<NamedTag>, u64)> {
    let roots: Vec<NamedTag> = fx
        .records
        .iter()
        .map(|r| r.nbt(Limits::saved()))
        .collect::<io::Result<_>>()?;
    let sections: u64 = roots
        .iter()
        .map(|r| sections_of(r).map_or(0, Vec::len) as u64)
        .sum();
    Ok((roots, sections))
}
fn work_container_only(fx: &Fixture) -> io::Result<u64> {
    let mut total = 0u64;
    for root in &fx.parsed {
        for section in sections_of(root)? {
            if let Some(blocks) = section.get("block_states") {
                total += PalettedContainer::from_nbt(blocks, BLOCK_CELLS, 4)?.palette_len() as u64;
            }
            if let Some(biomes) = section.get("biomes") {
                total += PalettedContainer::from_nbt(biomes, BIOME_CELLS, 1)?.palette_len() as u64;
            }
        }
    }
    Ok(total)
}
fn rewritten_hash(roots: &[NamedTag]) -> io::Result<String> {
    let mut h = Sha256::new();
    for root in roots {
        let bytes = horizon_core::nbt::write_named(root, Limits::saved())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(digest_hex(h))
}

fn bench_class(fx: &Fixture, registry: &BlockRegistry, repeats: usize) -> io::Result<Value> {
    let chunks = fx.positions.len();
    // Verified warmups (hash-checked) are inside `samples`' first call for
    // the checksum; full hashes are re-checked here against the last output.
    let (records, _) = work_region_read(fx)?;
    if payload_hash(&records) != fx.payload_sha256 {
        return Err(invalid("region_read payload hash mismatch"));
    }
    let region_read = samples(chunks, repeats, || Ok(work_region_read(fx)?.1))?;

    let (parts, _) = work_decompress(fx)?;
    if decompressed_hash(&parts) != fx.decompressed_sha256 {
        return Err(invalid("decompress payload hash mismatch"));
    }
    let decompress_alone = samples(chunks, repeats, || Ok(work_decompress(fx)?.1))?;

    let (parts, _) = work_read_decompress(fx)?;
    if decompressed_hash(&parts) != fx.decompressed_sha256 {
        return Err(invalid("read_plus_decompress hash mismatch"));
    }
    let read_plus_decompress = samples(chunks, repeats, || Ok(work_read_decompress(fx)?.1))?;

    let (roots, _) = work_nbt_parse(fx)?;
    if rewritten_hash(&roots)? != {
        // Hash of the decompressed bytes as rewritten (same writer output).
        let mut h = Sha256::new();
        for b in &fx.decompressed {
            h.update((b.len() as u64).to_le_bytes());
            h.update(b);
        }
        digest_hex(h)
    } {
        return Err(invalid("nbt_parse rewritten hash mismatch"));
    }
    let nbt_parse = samples(chunks, repeats, || Ok(work_nbt_parse(fx)?.1))?;

    let (roots, _) = work_record_nbt_fused(fx)?;
    if roots != fx.parsed {
        return Err(invalid("record_nbt_fused roots mismatch"));
    }
    let record_nbt_fused = samples(chunks, repeats, || Ok(work_record_nbt_fused(fx)?.1))?;

    let container_only_expected = work_container_only(fx)?;
    let container_only = samples(chunks, repeats, || {
        let got = work_container_only(fx)?;
        if got != container_only_expected {
            return Err(invalid("container_only checksum mismatch"));
        }
        Ok(got)
    })?;

    if blocks_biomes_hash(&fx.parsed, registry)? != fx.blocks_biomes_sha256 {
        return Err(invalid("palette unpack hash mismatch"));
    }
    let palette_unpack = samples(chunks, repeats, || {
        let hash = blocks_biomes_hash(&fx.parsed, registry)?;
        if hash != fx.blocks_biomes_sha256 {
            return Err(invalid("palette unpack hash mismatch"));
        }
        Ok(hash.len() as u64)
    })?;

    if light_hash(&fx.parsed)? != fx.light_sha256 {
        return Err(invalid("light unpack hash mismatch"));
    }
    let light_unpack = samples(chunks, repeats, || {
        let hash = light_hash(&fx.parsed)?;
        if hash != fx.light_sha256 {
            return Err(invalid("light unpack hash mismatch"));
        }
        Ok(hash.len() as u64)
    })?;

    if full_load_hash(&fx.region_path, &fx.positions, registry)? != fx.full_load_sha256 {
        return Err(invalid("full load hash mismatch"));
    }
    let full_load = samples(chunks, repeats, || {
        let hash = full_load_hash(&fx.region_path, &fx.positions, registry)?;
        if hash != fx.full_load_sha256 {
            return Err(invalid("full load hash mismatch"));
        }
        Ok(hash.len() as u64)
    })?;

    Ok(json!({
        "class": fx.name,
        "chunks": chunks,
        "payload_bytes": fx.payload_bytes,
        "decompressed_bytes": fx.decompressed_bytes,
        "payload_sha256": fx.payload_sha256,
        "decompressed_sha256": fx.decompressed_sha256,
        "blocks_biomes_sha256": fx.blocks_biomes_sha256,
        "light_sha256": fx.light_sha256,
        "loaded_state_sha256": fx.loaded_state_sha256,
        "full_load_sha256": fx.full_load_sha256,
        "phases": {
            "region_read": stats(&region_read),
            "decompress_alone": stats(&decompress_alone),
            "read_plus_decompress": stats(&read_plus_decompress),
            "nbt_parse": stats(&nbt_parse),
            "record_nbt_fused_decode_plus_parse": stats(&record_nbt_fused),
            "paletted_container_from_nbt_only": stats(&container_only),
            "palette_unpack_blocks_biomes_to_hash": stats(&palette_unpack),
            "light_nibble_unpack_to_hash": stats(&light_unpack),
            "full_load_region_to_loaded_hash": stats(&full_load),
        },
    }))
}

const PHASES: [&str; 9] = [
    "region_read",
    "decompress_alone",
    "read_plus_decompress",
    "nbt_parse",
    "record_nbt_fused_decode_plus_parse",
    "paletted_container_from_nbt_only",
    "palette_unpack_blocks_biomes_to_hash",
    "light_nibble_unpack_to_hash",
    "full_load_region_to_loaded_hash",
];

fn print_text(report: &Value) {
    if report["repeats"].is_null() {
        println!(
            "chunk_loading small loop (seed {}, {} chunks/class; hashes verified every iteration)",
            report["seed"], report["chunks_per_class"]
        );
    } else {
        println!(
            "chunk_loading bench (seed {}, {} chunks/class, {} repeats; ns/chunk, median/MAD%)",
            report["seed"], report["chunks_per_class"], report["repeats"]
        );
    }
    fn short(value: &Value) -> String {
        let s = value.as_str().unwrap_or("?");
        s.chars().take(12).collect()
    }
    for class in report["classes"].as_array().cloned().unwrap_or_default() {
        if class.get("phases").is_none() {
            println!(
                "{}: iterations {} sha256 {} loaded {}",
                class["class"].as_str().unwrap_or("?"),
                class["iterations"],
                short(&class["payload_sha256"]),
                short(&class["loaded_state_sha256"]),
            );
            continue;
        }
        println!(
            "{}: payload {}B sha256 {} loaded {}",
            class["class"].as_str().unwrap_or("?"),
            class["payload_bytes"],
            short(&class["payload_sha256"]),
            short(&class["loaded_state_sha256"]),
        );
        for phase in PHASES {
            let s = &class["phases"][phase];
            println!(
                "  {phase:>42}: median {:.1}, MAD {:.1} ({:.2}%)",
                s["median"].as_f64().unwrap_or(f64::NAN),
                s["mad"].as_f64().unwrap_or(f64::NAN),
                s["mad_over_median"].as_f64().unwrap_or(f64::NAN) * 100.0,
            );
        }
    }
}

fn emit(report: &Value, config: &Config) -> io::Result<()> {
    match &config.json {
        Some(Some(path)) => {
            fs::write(path, serde_json::to_string_pretty(report).unwrap())?;
            print_text(report);
        }
        Some(None) => println!("{}", serde_json::to_string_pretty(report).unwrap()),
        None => print_text(report),
    }
    Ok(())
}

/// Lexically absolute form of `path` (`.`/`..` folded without touching the
/// filesystem), for comparing caller paths against bench-owned ones.
fn absolute_lexical(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Create a fresh bench-owned fixture directory inside `scratch`. The name
/// is unique to this process/run, so a pre-existing caller file (even one
/// named like a fixture region) is never deleted or overwritten; only this
/// directory is removed again at the end of the run.
fn reserve_fixture_dir(scratch: &Path) -> io::Result<PathBuf> {
    for attempt in 0..1000u32 {
        let candidate = scratch.join(format!(
            "chunk_loading_bench_fixtures_{}_{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(invalid(
        "could not reserve a unique fixture directory in the scratch dir",
    ))
}

/// Fixture region names are `r.<class>.0.mca`.
fn is_fixture_region_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(class) = name
        .strip_prefix("r.")
        .and_then(|rest| rest.strip_suffix(".0.mca"))
    else {
        return false;
    };
    !class.is_empty() && class.bytes().all(|b| b.is_ascii_digit())
}

pub fn report(config: Config) -> io::Result<()> {
    if !(1..=1024).contains(&config.chunks) {
        return Err(invalid("--chunks must be in 1..=1024"));
    }
    if let Some(seconds) = config.small_seconds
        && (!seconds.is_finite() || seconds < 0.0)
    {
        return Err(invalid("--small requires a finite, non-negative duration"));
    }
    fs::create_dir_all(&config.scratch)?;
    let fixtures_dir = reserve_fixture_dir(&config.scratch)?;
    // `--json` must not alias a fixture path: neither anything inside the
    // bench-owned fixture dir (removed when the run ends), nor the canonical
    // `<scratch>/r.<class>.0.mca` fixture location, so an output path can
    // never overwrite a fixture (or a caller's pre-existing file there).
    let json_aliases_fixture = match &config.json {
        Some(Some(json_path)) => {
            let json_abs = absolute_lexical(json_path);
            json_abs.starts_with(absolute_lexical(&fixtures_dir))
                || (json_abs.parent() == Some(absolute_lexical(&config.scratch).as_path())
                    && json_abs.file_name().is_some_and(is_fixture_region_name))
        }
        _ => false,
    };
    if json_aliases_fixture {
        let _ = fs::remove_dir(&fixtures_dir);
        return Err(invalid(
            "--json path aliases a bench fixture path; choose an output path outside the scratch fixture files",
        ));
    }
    let registry = build_registry()?;
    let pool = all_state_tags();
    let small = config.small_seconds.is_some();
    let chunks = if small {
        config.chunks.min(2)
    } else {
        config.chunks
    };
    let mut fixtures = Vec::new();
    for (idx, spec) in class_specs().iter().enumerate() {
        match build_fixture(
            spec,
            idx,
            chunks,
            &fixtures_dir,
            config.seed,
            &registry,
            &pool,
        ) {
            Ok(fx) => fixtures.push(fx),
            Err(e) => {
                let _ = fs::remove_dir_all(&fixtures_dir);
                return Err(e);
            }
        }
    }

    let result = if let Some(seconds) = config.small_seconds {
        run_small(&fixtures, &registry, seconds, &config)
    } else {
        let mut classes = Vec::new();
        for fx in &fixtures {
            classes.push(bench_class(fx, &registry, config.repeats)?);
        }
        let report = json!({
            "benchmark": "chunk_loading",
            "version": 1,
            "unit": "ns_per_chunk",
            "seed": config.seed,
            "chunks_per_class": chunks,
            "repeats": config.repeats,
            "compression": "zlib",
            "scratch_dir": config.scratch.display().to_string(),
            "hashing": "sha256; verified twice in-process (setup pass + independent second pass from the region file) and in a checked warmup per phase",
            "loaded_state_definition": "sha256(blocks_biomes_hex + \":\" + light_hex); blocks_biomes = section Y + resident block-state ids + biome tags, light = unpacked BlockLight/SkyLight nibbles (bench-local even=low nibble; no public light unpack API in horizon-world)",
            "classes": classes,
        });
        emit(&report, &config)
    };

    // Only the bench-owned fixture directory created above is removed;
    // everything else in the caller's scratch dir is left untouched.
    let _ = fs::remove_dir_all(&fixtures_dir);
    result
}

fn run_small(
    fixtures: &[Fixture],
    registry: &BlockRegistry,
    seconds: f64,
    config: &Config,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs_f64(seconds.clamp(0.05, 3600.0));
    let mut iterations = vec![0u64; fixtures.len()];
    while Instant::now() < deadline {
        for (i, fx) in fixtures.iter().enumerate() {
            if Instant::now() >= deadline {
                break;
            }
            let hash = full_load_hash(&fx.region_path, &fx.positions, registry)?;
            if hash != fx.full_load_sha256 {
                return Err(invalid("small-mode full load hash mismatch"));
            }
            iterations[i] += 1;
            black_box(&hash);
        }
    }
    let classes: Vec<Value> = fixtures
        .iter()
        .enumerate()
        .map(|(i, fx)| {
            json!({
                "class": fx.name,
                "chunks": fx.positions.len(),
                "iterations": iterations[i],
                "payload_sha256": fx.payload_sha256,
                "loaded_state_sha256": fx.loaded_state_sha256,
                "full_load_sha256": fx.full_load_sha256,
            })
        })
        .collect();
    let report = json!({
        "benchmark": "chunk_loading_small",
        "version": 1,
        "seed": config.seed,
        "requested_seconds": seconds,
        "chunks_per_class": if fixtures.is_empty() { 0 } else { fixtures[0].positions.len() },
        "compression": "zlib",
        "scratch_dir": config.scratch.display().to_string(),
        "note": "loop full_load region->decode->parse->unpack+light until the deadline; for callgrind/cachegrind `--small=SECONDS`",
        "classes": classes,
    });
    emit(&report, config)
}
