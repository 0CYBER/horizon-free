//! Baked far terrain: the generator's far samples (`LodSampler::grid`), kept
//! in the dimension's folder (`horizon_lod/`) so the next session draws them
//! without sampling the noise again. The detail chunks' columns are kept by
//! `lod::cache`. A server's far tiles (`lod_net`) are sampled from it after a
//! restart: the generator is most of what a tile costs.
//!
//! Only generator output is baked: saved chunks still override it
//! (`save::SavedLodSampler`), so edits show as before and nothing here ever
//! depends on them. A fingerprint of the game build, the world's data packs,
//! the world's seed and settings, the block and biome registries and the
//! level's shape guards the folder; when any of them changes it is emptied.
//! Reduced far detail's approximate samples are kept apart from full ones.
//!
//! One [`LodBake`] serves a folder for as long as any user holds it: the
//! server's sampling threads, each with a sampler of its own, share it (two
//! instances appending to the same file overwrite each other's records). The
//! folder is held to a size: past it the bucket files written longest ago go.
//! A record that can't be read is forgotten, so the sample that replaces it is
//! kept.
use super::{Column, Span, Surface};
use crate::{chunk::LevelShape, fast_hash::FxHashMap};
use horizon_world::registry::BlockStateId;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const FORMAT: &str = "horizon-lod-bake 4";
const FOLDER: &str = "horizon_lod";
const FINGERPRINT: &str = "fingerprint.txt";
/// Tiles per bucket file side.
const GRID_BUCKET: i32 = 8;
/// The key written before each record: kind, x, z, stride, side.
const KEY_BYTES: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// `LodSampler::grid(x, z, stride, side)`, sampled approximately or not.
    Grid {
        approximate: bool,
        x: i32,
        z: i32,
        stride: i32,
        side: u16,
    },
}
impl Key {
    fn file(self) -> String {
        match self {
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            } => {
                let span = stride * i32::from(side) * GRID_BUCKET;
                format!(
                    "{}{stride}x{side}.{}.{}.bin",
                    if approximate { "a" } else { "g" },
                    x.div_euclid(span),
                    z.div_euclid(span)
                )
            }
        }
    }
    fn bytes(self) -> [u8; KEY_BYTES] {
        let (kind, x, z, stride, side) = match self {
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            } => (u8::from(approximate), x, z, stride, side),
        };
        let mut out = [0; KEY_BYTES];
        out[0] = kind;
        out[1..5].copy_from_slice(&x.to_le_bytes());
        out[5..9].copy_from_slice(&z.to_le_bytes());
        out[9..13].copy_from_slice(&stride.to_le_bytes());
        out[13..15].copy_from_slice(&side.to_le_bytes());
        out
    }
    fn from_bytes(b: &[u8; KEY_BYTES]) -> Option<Self> {
        let int = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        match b[0] {
            kind @ (0 | 1) => Some(Key::Grid {
                approximate: kind == 1,
                x: int(1),
                z: int(5),
                stride: int(9),
                side: u16::from_le_bytes([b[13], b[14]]),
            }),
            _ => None,
        }
    }
}

/// Truncated SHA-256 tag prepended to each LZ4-compressed bake record so bit flips in valid
/// fields (e.g. `Span::light`) are rejected the same way zlib's Adler-32 checksum rejected them.
fn record_tag(payload: &[u8]) -> [u8; 4] {
    let digest = Sha256::digest(payload);
    [digest[0], digest[1], digest[2], digest[3]]
}

/// One append-only file of records: `[u32 length][key][4-byte tag][lz4 columns]`.
struct Bucket {
    file: fs::File,
    /// Each record's compressed columns: offset and length.
    index: FxHashMap<Key, (u64, u32)>,
    end: u64,
}
impl Bucket {
    fn open(path: &Path) -> std::io::Result<Self> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let mut index = FxHashMap::default();
        let mut end = 0u64;
        let len = file.metadata()?.len();
        {
            let mut reader = BufReader::new(&mut file);
            loop {
                let mut length = [0; 4];
                if reader.read_exact(&mut length).is_err() {
                    break;
                }
                let length = u32::from_le_bytes(length);
                let mut key = [0; KEY_BYTES];
                if (length as usize) < KEY_BYTES || reader.read_exact(&mut key).is_err() {
                    break;
                }
                let Some(key) = Key::from_bytes(&key) else {
                    break;
                };
                let body = length - KEY_BYTES as u32;
                let start = end + 4 + KEY_BYTES as u64;
                // A record cut short by a crash ends the file there.
                if start + u64::from(body) > len || reader.seek_relative(i64::from(body)).is_err() {
                    break;
                }
                index.insert(key, (start, body));
                end = start + u64::from(body);
            }
        }
        if len != end {
            file.set_len(end)?;
        }
        Ok(Self { file, index, end })
    }
    /// Forgets `key` only while the index still points at the record that was read:
    /// a fresher sample may have replaced it since, and that one must stay.
    fn forget_if(&mut self, key: Key, offset: u64, length: u32) {
        if self.index.get(&key) == Some(&(offset, length)) {
            self.index.remove(&key);
        }
    }
    fn read(&mut self, key: Key) -> Option<(u64, u32, Vec<u8>)> {
        let &(offset, length) = self.index.get(&key)?;
        let mut body = vec![0; length as usize];
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        self.file.read_exact(&mut body).ok()?;
        Some((offset, length, body))
    }
    fn append(&mut self, key: Key, body: &[u8]) -> std::io::Result<()> {
        let length = (KEY_BYTES + body.len()) as u32;
        let mut record = Vec::with_capacity(4 + length as usize);
        record.extend_from_slice(&length.to_le_bytes());
        record.extend_from_slice(&key.bytes());
        record.extend_from_slice(body);
        self.file.seek(SeekFrom::Start(self.end))?;
        self.file.write_all(&record)?;
        let start = self.end + 4 + KEY_BYTES as u64;
        self.index.insert(key, (start, body.len() as u32));
        self.end = start + body.len() as u64;
        Ok(())
    }
}

/// The folders baked in this process, so that a second `open` of one (another sampler of the same
/// level) gets the instance already appending to its files.
static OPEN: Mutex<Vec<(PathBuf, Weak<LodBake>)>> = Mutex::new(Vec::new());
/// What a folder keeps by default, in bytes, per dimension.
pub const DEFAULT_LIMIT: u64 = 512 << 20;
/// Past its limit a folder is brought down to this share of it, so that it isn't swept at every record.
const SWEEP_TO: u64 = 90;

/// A dimension's baked far terrain, shared by the far sampling threads.
pub struct LodBake {
    dir: PathBuf,
    /// Open buckets by file name; `None` for one that failed to open.
    buckets: Mutex<FxHashMap<String, Arc<Mutex<Option<Option<Bucket>>>>>>,
    /// Bytes of bucket files in the folder, and what it is held to.
    size: AtomicU64,
    limit: AtomicU64,
    /// The fingerprint the folder was emptied to at open; a second open whose
    /// arguments make a different one must not be served this instance's records.
    fingerprint: String,
}
impl LodBake {
    /// Opens `dimension/horizon_lod`, emptying it when its fingerprint is not
    /// this build's, world's (`world` makes what the generator takes from the world's
    /// settings, as its seed), level's and registries'. The folder is held to `limit` bytes.
    /// `None` (no baking) on an error, or when `limit` is 0. A folder open already is returned
    /// only when its fingerprint is this call's too (its limit becomes this call's); while the
    /// old holders live, a changed fingerprint gets `None` — the folder cannot be emptied
    /// under them, and their records are not this call's to serve.
    pub fn open(
        dimension: &Path,
        shape: LevelShape,
        block_states: usize,
        biomes: usize,
        world: impl FnOnce() -> String,
        limit: u64,
    ) -> Option<Arc<Self>> {
        if limit == 0 {
            return None;
        }
        let fingerprint = fingerprint(dimension, shape, block_states, biomes, &world());
        // The same folder spelled two ways (a symlink, a `./`) is one folder.
        let key_dir = fs::canonicalize(dimension).unwrap_or_else(|_| dimension.to_path_buf());
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|(_, bake)| bake.strong_count() > 0);
        if let Some(bake) = open
            .iter()
            .find(|(dir, _)| dir.as_path() == key_dir.as_path())
            .and_then(|(_, b)| b.upgrade())
        {
            if bake.fingerprint != fingerprint {
                return None;
            }
            bake.limit.store(limit, Ordering::Relaxed);
            drop(open);
            bake.sweep();
            return Some(bake);
        }
        let dir = dimension.join(FOLDER);
        let current = fs::read_to_string(dir.join(FINGERPRINT)).ok();
        if current.as_deref() != Some(fingerprint.as_str()) {
            if current.is_some() {
                log::info!("Horizon: baked far terrain is out of date; baking it again");
            }
            let reset = || -> std::io::Result<()> {
                if dir.exists() {
                    fs::remove_dir_all(&dir)?;
                }
                fs::create_dir_all(&dir)?;
                fs::write(dir.join(FINGERPRINT), &fingerprint)
            };
            if let Err(e) = reset() {
                log::warn!(
                    "Horizon: far terrain will not be baked ({}): {e}",
                    dir.display()
                );
                return None;
            }
        }
        let size = bucket_files(&dir).iter().map(|(_, _, len)| len).sum();
        let bake = Arc::new(Self {
            dir,
            buckets: Mutex::new(FxHashMap::default()),
            size: AtomicU64::new(size),
            limit: AtomicU64::new(limit),
            fingerprint,
        });
        open.push((key_dir, Arc::downgrade(&bake)));
        drop(open);
        bake.sweep();
        Some(bake)
    }
    /// Past the limit, drops the bucket files written longest ago (never the newest one) until
    /// the folder is under [`SWEEP_TO`] percent of it.
    fn sweep(&self) {
        let limit = self.limit.load(Ordering::Relaxed);
        if self.size.load(Ordering::Relaxed) <= limit {
            return;
        }
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let mut files = bucket_files(&self.dir);
        files.sort_by_key(|(modified, ..)| *modified);
        let mut size: u64 = files.iter().map(|(_, _, len)| len).sum();
        let mut removed: u64 = 0;
        let target = limit / 100 * SWEEP_TO;
        for (_, name, len) in files.iter().take(files.len().saturating_sub(1)) {
            if size <= target {
                break;
            }
            if buckets
                .get(name)
                .is_some_and(|slot| Arc::strong_count(slot) > 1)
            {
                continue;
            }
            // Its handle first (a file can't go while it is open on some systems).
            buckets.remove(name);
            match fs::remove_file(self.dir.join(name)) {
                Ok(()) => {
                    size -= len;
                    removed += len;
                }
                Err(e) => log::warn!("Horizon: baked far terrain {name}: {e}"),
            }
        }
        if removed > 0 {
            let mut cur = self.size.load(Ordering::Relaxed);
            while let Err(next) = self.size.compare_exchange_weak(
                cur,
                cur.saturating_sub(removed),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                cur = next;
            }
        }
    }
    fn with_bucket<T>(&self, key: Key, f: impl FnOnce(&mut Bucket) -> Option<T>) -> Option<T> {
        let name = key.file();
        let lock = {
            let mut buckets = self.buckets.lock().unwrap();
            buckets
                .entry(name.clone())
                .or_insert_with(|| Arc::new(Mutex::new(None)))
                .clone()
        };
        let mut guard = lock.lock().unwrap();
        let slot = guard.get_or_insert_with(|| match Bucket::open(&self.dir.join(&name)) {
            Ok(bucket) => Some(bucket),
            Err(e) => {
                log::warn!("Horizon: baked far terrain {name}: {e}");
                None
            }
        });
        let bucket = slot.as_mut()?;
        f(bucket)
    }
    fn get(&self, key: Key, count: usize) -> Option<Vec<Column>> {
        const MAX_BAKE_RAW: usize = 64 << 20;
        let (offset, length, body) = self.with_bucket(key, |bucket| bucket.read(key))?;
        let columns = body
            .split_first_chunk::<4>()
            .filter(|(tag, lz4)| record_tag(lz4) == **tag)
            .and_then(|(_, lz4)| lz4_flex::block::uncompressed_size(lz4).ok())
            .filter(|(size, _)| *size <= MAX_BAKE_RAW)
            .and_then(|(size, payload)| lz4_flex::block::decompress(payload, size).ok())
            .and_then(|raw| decode(&raw, count));
        if columns.is_none() {
            // Damaged or oversized: sampled again, and the new sample is kept in its place.
            // Only the record that was read is forgotten, so a fresher sample kept meanwhile stays.
            self.with_bucket(key, |bucket| {
                bucket.forget_if(key, offset, length);
                Some(())
            });
        }
        columns
    }
    fn put(&self, key: Key, columns: &[Column]) {
        if self.with_bucket(key, |bucket| Some(bucket.index.contains_key(&key))) != Some(false) {
            return;
        }
        let lz4 = lz4_flex::compress_prepend_size(&encode(columns));
        let mut body = Vec::with_capacity(4 + lz4.len());
        body.extend_from_slice(&record_tag(&lz4));
        body.extend_from_slice(&lz4);
        self.with_bucket(key, |bucket| {
            if !bucket.index.contains_key(&key) {
                match bucket.append(key, &body) {
                    Ok(()) => {
                        self.size
                            .fetch_add((4 + KEY_BYTES + body.len()) as u64, Ordering::Relaxed);
                    }
                    Err(e) => log::warn!("Horizon: baking far terrain: {e}"),
                }
            }
            Some(())
        });
        if self.size.load(Ordering::Relaxed) > self.limit.load(Ordering::Relaxed) {
            self.sweep();
        }
    }
    /// The baked `LodSampler::grid` result, if any.
    pub fn grid(
        &self,
        approximate: bool,
        [x, z]: [i32; 2],
        stride: i32,
        side: usize,
    ) -> Option<Vec<Column>> {
        let side16 = u16::try_from(side).ok()?;
        self.get(
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side: side16,
            },
            side * side,
        )
    }
    pub fn put_grid(
        &self,
        approximate: bool,
        [x, z]: [i32; 2],
        stride: i32,
        side: usize,
        columns: &[Column],
    ) {
        // A failed direct sample comes back as empty columns: never keep it.
        let Ok(side) = u16::try_from(side) else {
            return;
        };
        if columns.iter().all(|c| *c == Column::default()) {
            return;
        }
        self.put(
            Key::Grid {
                approximate,
                x,
                z,
                stride,
                side,
            },
            columns,
        );
    }
}

/// The bucket files of a folder: when each was last written, its name and size.
fn bucket_files(dir: &Path) -> Vec<(std::time::SystemTime, String, u64)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            (name.ends_with(".bin") && meta.is_file()).then(|| {
                (
                    meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                    name,
                    meta.len(),
                )
            })
        })
        .collect()
}

/// What baked columns depend on: the game build, the level, the registries, the world's data packs
/// and `world`, what else the generator takes from the world (its seed and settings).
fn fingerprint(
    dimension: &Path,
    shape: LevelShape,
    block_states: usize,
    biomes: usize,
    world: &str,
) -> String {
    let build = super::cache::build_key(block_states, biomes);
    let packs = world_packs_digest(dimension);
    format!(
        "{FORMAT}\nbuild {build:016x}\nlevel {} {}\ndatapacks {packs}\nworld {world}\n",
        shape.min_y, shape.height,
    )
}
/// `files_digest` of the data packs of the world `dimension` is a folder of.
pub fn world_packs_digest(dimension: &Path) -> String {
    // `dimensions/<namespace>/<path>` inside the world folder.
    dimension
        .ancestors()
        .nth(3)
        .map(|world| files_digest(&world.join("datapacks")))
        .unwrap_or_default()
}
/// Every file under `root`: its path, size and a digest of its content. Not the change time: a
/// world copied between machines (tar, adb push, a sync) keeps its content and loses its times,
/// and a folder baked on one machine must be read on the other.
pub fn files_digest(root: &Path) -> String {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(path);
            } else {
                // Only a regular file is read: a FIFO would block the world's open, and a
                // link to a device never ends.
                let bytes = if fs::metadata(&path).is_ok_and(|m| m.is_file()) {
                    fs::read(&path).unwrap_or_default()
                } else {
                    Vec::new()
                };
                let content: String = Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let relative = path.strip_prefix(root).unwrap_or(&path);
                // Separators as `/` whichever system wrote the path.
                let relative = relative.to_string_lossy().replace('\\', "/");
                files.push(format!("{relative} {} {content}", meta.len()));
            }
        }
    }
    files.sort_unstable();
    let mut hash = Sha256::new();
    for file in &files {
        hash.update(file.as_bytes());
        hash.update(b"\n");
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn encode(columns: &[Column]) -> Vec<u8> {
    let mut out = Vec::with_capacity(columns.len() * 24);
    out.extend_from_slice(&(columns.len() as u32).to_le_bytes());
    for column in columns {
        match column.surface {
            None => out.push(0),
            Some(s) => {
                out.push(if s.water.is_some() { 2 } else { 1 });
                out.extend_from_slice(&s.height.to_le_bytes());
                out.extend_from_slice(&s.state.0.to_le_bytes());
                out.extend_from_slice(&s.biome.to_le_bytes());
                if let Some((height, state)) = s.water {
                    out.extend_from_slice(&height.to_le_bytes());
                    out.extend_from_slice(&state.0.to_le_bytes());
                }
            }
        }
        out.extend_from_slice(&(column.spans.len() as u16).to_le_bytes());
        for span in &column.spans {
            out.extend_from_slice(&span.min.to_le_bytes());
            out.extend_from_slice(&span.max.to_le_bytes());
            out.extend_from_slice(&span.state.0.to_le_bytes());
            out.extend_from_slice(&span.biome.to_le_bytes());
            out.extend_from_slice(&span.light.to_le_bytes());
        }
    }
    out
}
fn decode(mut b: &[u8], count: usize) -> Option<Vec<Column>> {
    fn take<const N: usize>(b: &mut &[u8]) -> Option<[u8; N]> {
        let (head, rest) = b.split_first_chunk::<N>()?;
        *b = rest;
        Some(*head)
    }
    let i32_ = |b: &mut &[u8]| take::<4>(b).map(i32::from_le_bytes);
    let u32_ = |b: &mut &[u8]| take::<4>(b).map(u32::from_le_bytes);
    let u16_ = |b: &mut &[u8]| take::<2>(b).map(u16::from_le_bytes);
    let i16_ = |b: &mut &[u8]| take::<2>(b).map(i16::from_le_bytes);
    if u32_(&mut b)? as usize != count {
        return None;
    }
    let mut columns = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = take::<1>(&mut b)?[0];
        let surface = match kind {
            0 => None,
            1 | 2 => {
                let height = i32_(&mut b)?;
                let state = BlockStateId(u32_(&mut b)?);
                let biome = u16_(&mut b)?;
                let water = if kind == 2 {
                    Some((i32_(&mut b)?, BlockStateId(u32_(&mut b)?)))
                } else {
                    None
                };
                Some(Surface {
                    height,
                    state,
                    water,
                    biome,
                })
            }
            _ => return None,
        };
        let spans = (0..u16_(&mut b)?)
            .map(|_| {
                Some(Span {
                    min: i16_(&mut b)?,
                    max: i16_(&mut b)?,
                    state: BlockStateId(u32_(&mut b)?),
                    biome: u16_(&mut b)?,
                    light: u16_(&mut b)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        columns.push(Column {
            surface,
            spans: spans.into(),
        });
    }
    b.is_empty().then_some(columns)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(seed: i32) -> Column {
        Column {
            surface: Some(Surface {
                height: 70 + seed,
                state: BlockStateId(9),
                water: (seed % 2 == 0).then_some((80, BlockStateId(86))),
                biome: 3,
            }),
            spans: vec![
                Span {
                    min: -64,
                    max: (70 + seed) as i16,
                    state: BlockStateId(1),
                    biome: 3,
                    light: 0,
                },
                Span {
                    min: (70 + seed) as i16,
                    max: 80,
                    state: BlockStateId(86),
                    biome: 3,
                    light: 240,
                },
            ]
            .into(),
        }
    }
    #[test]
    fn columns_round_trip_and_survive_reopening() {
        let world = std::env::temp_dir().join(format!("horizon-lod-bake-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let other: Vec<Column> = (1..257).map(sample).collect();
        let shape = LevelShape::OVERWORLD;
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            assert_eq!(bake.grid(false, [-64, 32], 4, 16), None);
            bake.put_grid(false, [-64, 32], 4, 16, &grid);
            // A second put of the same key is ignored, not appended.
            bake.put_grid(false, [-64, 32], 4, 16, &[sample(-1)]);
            assert_eq!(
                bake.grid(false, [-64, 32], 4, 16).as_deref(),
                Some(&grid[..])
            );
            // Reduced far detail's samples are kept apart from full ones.
            assert_eq!(bake.grid(true, [-64, 32], 4, 16), None);
            bake.put_grid(true, [-64, 32], 4, 16, &other);
            assert_eq!(
                bake.grid(true, [-64, 32], 4, 16).as_deref(),
                Some(&other[..])
            );
        }
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(
            bake.grid(false, [-64, 32], 4, 16).as_deref(),
            Some(&grid[..])
        );
        assert_eq!(bake.grid(false, [-64, 48], 4, 16), None);
        drop(bake);
        // A cut-off record (a crash mid-write) is dropped, the rest is kept:
        // (-128, 32) shares (-64, 32)'s bucket file.
        let key = Key::Grid {
            approximate: false,
            x: -64,
            z: 32,
            stride: 4,
            side: 16,
        };
        let file = dimension.join(FOLDER).join(key.file());
        let full = fs::metadata(&file).unwrap().len();
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        bake.put_grid(false, [-128, 32], 4, 16, &other);
        drop(bake);
        let f = fs::OpenOptions::new().write(true).open(&file).unwrap();
        f.set_len(fs::metadata(&file).unwrap().len() - 5).unwrap();
        drop(f);
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [-128, 32], 4, 16), None);
        assert_eq!(
            bake.grid(false, [-64, 32], 4, 16).as_deref(),
            Some(&grid[..])
        );
        assert_eq!(fs::metadata(&file).unwrap().len(), full);
        drop(bake);
        // Another registry (or data pack, build or level shape) empties the folder.
        let bake = LodBake::open(&dimension, shape, 101, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [-64, 32], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }
    fn world(name: &str) -> (PathBuf, PathBuf) {
        let world = std::env::temp_dir().join(format!("horizon-lod-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        (world, dimension)
    }

    #[test]
    fn threads_sharing_a_folder_do_not_overwrite_each_others_records() {
        let (world, dimension) = world("shared");
        let shape = LevelShape::OVERWORLD;
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        // The same folder asked for again (another sampler of the level) is the same instance.
        let again = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert!(Arc::ptr_eq(&bake, &again));
        // Tiles of one bucket file (neighbours), baked by several threads at once.
        let tiles: Vec<(i32, Vec<Column>)> = (0..64)
            .map(|n| (n * 16, (n..n + 256).map(sample).collect()))
            .collect();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let (bake, tiles) = (&bake, &tiles);
                scope.spawn(move || {
                    for (x, grid) in tiles.iter().skip(thread).step_by(4) {
                        bake.put_grid(false, [*x, 0], 1, 16, grid);
                    }
                });
            }
        });
        drop((bake, again));
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        for (x, grid) in &tiles {
            assert_eq!(
                bake.grid(false, [*x, 0], 1, 16).as_deref(),
                Some(&grid[..]),
                "tile {x}"
            );
        }
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_damaged_record_is_forgotten_and_the_sample_that_replaces_it_is_kept() {
        let (world, dimension) = world("damaged");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let newer: Vec<Column> = (5..261).map(sample).collect();
        let key = Key::Grid {
            approximate: false,
            x: 0,
            z: 0,
            stride: 1,
            side: 16,
        };
        let file = dimension.join(FOLDER).join(key.file());
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            bake.put_grid(false, [0, 0], 1, 16, &grid);
        }
        // A byte in the middle of the deflated columns changes.
        let mut bytes = fs::read(&file).unwrap();
        let at = 4 + KEY_BYTES + (bytes.len() - 4 - KEY_BYTES) / 2;
        bytes[at] ^= 0x5a;
        fs::write(&file, bytes).unwrap();
        {
            let bake =
                LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
            assert_eq!(bake.grid(false, [0, 0], 1, 16), None);
            bake.put_grid(false, [0, 0], 1, 16, &newer);
            assert_eq!(bake.grid(false, [0, 0], 1, 16).as_deref(), Some(&newer[..]));
        }
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, DEFAULT_LIMIT).unwrap();
        assert_eq!(bake.grid(false, [0, 0], 1, 16).as_deref(), Some(&newer[..]));
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn past_its_limit_the_bucket_files_written_longest_ago_go() {
        let (world, dimension) = world("limit");
        let shape = LevelShape::OVERWORLD;
        let folder = dimension.join(FOLDER);
        let one = |n: i32| -> Vec<Column> { (n..n + 256).map(sample).collect() };
        // Buckets are 8 tiles wide: x = 0, 4096, ... (stride 32 x 16 columns x 8) are separate files.
        let x = |n: i32| n * 4096;
        // What a file of one tile weighs.
        let tile_bytes = {
            let bake = LodBake::open(&dimension, shape, 100, 10, String::new, u64::MAX).unwrap();
            bake.put_grid(false, [x(0), 0], 32, 16, &one(0));
            fs::metadata(
                folder.join(
                    Key::Grid {
                        approximate: false,
                        x: x(0),
                        z: 0,
                        stride: 32,
                        side: 16,
                    }
                    .file(),
                ),
            )
            .unwrap()
            .len()
        };
        let bake = LodBake::open(&dimension, shape, 100, 10, String::new, tile_bytes * 4).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        let first = Key::Grid {
            approximate: false,
            x: x(0),
            z: 0,
            stride: 32,
            side: 16,
        };
        fs::File::options()
            .write(true)
            .open(folder.join(first.file()))
            .unwrap()
            .set_modified(old - std::time::Duration::from_secs(100))
            .unwrap();
        for n in 1..8 {
            bake.put_grid(false, [x(n), 0], 32, 16, &one(n));
            // Written longest ago first: file n a while before file n + 1.
            let key = Key::Grid {
                approximate: false,
                x: x(n),
                z: 0,
                stride: 32,
                side: 16,
            };
            let when = old + std::time::Duration::from_secs(n as u64 * 100);
            let _ = fs::File::options()
                .write(true)
                .open(folder.join(key.file()))
                .unwrap()
                .set_modified(when);
        }
        // The newest is the one that was written last, whatever the clock says of the others.
        bake.put_grid(false, [x(8), 0], 32, 16, &one(8));
        let weight: u64 = bucket_files(&folder).iter().map(|(_, _, len)| len).sum();
        assert!(
            weight <= tile_bytes * 4,
            "{weight} bytes held to {}",
            tile_bytes * 4
        );
        assert_eq!(
            bake.grid(false, [x(8), 0], 32, 16).as_deref(),
            Some(&one(8)[..])
        );
        assert_eq!(bake.grid(false, [x(0), 0], 32, 16), None);
        assert_eq!(bake.grid(false, [x(1), 0], 32, 16), None);
        // Gone, and baked again when asked for again.
        bake.put_grid(false, [x(0), 0], 32, 16, &one(0));
        assert_eq!(
            bake.grid(false, [x(0), 0], 32, 16).as_deref(),
            Some(&one(0)[..])
        );
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn the_packs_digest_follows_content_not_change_times() {
        let (world, _) = world("digest");
        let packs = world.join("datapacks").join("one").join("data");
        fs::create_dir_all(&packs).unwrap();
        let file = packs.join("a.json");
        fs::write(&file, "{}").unwrap();
        let first = files_digest(&world.join("datapacks"));
        let moved = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(moved)
            .unwrap();
        assert_eq!(files_digest(&world.join("datapacks")), first);
        fs::write(&file, "{ }").unwrap();
        assert_ne!(files_digest(&world.join("datapacks")), first);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_limit_of_nothing_bakes_nothing() {
        let (world, dimension) = world("none");
        assert!(LodBake::open(&dimension, LevelShape::OVERWORLD, 1, 1, String::new, 0).is_none());
        assert!(!dimension.join(FOLDER).exists());
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn another_seed_or_world_setting_empties_the_folder() {
        let (world, dimension) = world("seed");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        {
            let bake = LodBake::open(
                &dimension,
                shape,
                100,
                10,
                || "seed 1".into(),
                DEFAULT_LIMIT,
            )
            .unwrap();
            bake.put_grid(false, [0, 0], 4, 16, &grid);
        }
        {
            let bake = LodBake::open(
                &dimension,
                shape,
                100,
                10,
                || "seed 1".into(),
                DEFAULT_LIMIT,
            )
            .unwrap();
            assert_eq!(bake.grid(false, [0, 0], 4, 16).as_deref(), Some(&grid[..]));
        }
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert_eq!(bake.grid(false, [0, 0], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn a_live_folder_is_not_served_to_a_changed_fingerprint() {
        let (world, dimension) = world("overlap");
        let shape = LevelShape::OVERWORLD;
        let grid: Vec<Column> = (0..256).map(sample).collect();
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 1".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        bake.put_grid(false, [0, 0], 4, 16, &grid);
        // While the first holders live, a changed seed gets no bake of the old one's
        // records instead of the shared instance (and the folder is not emptied under them).
        let changed = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        );
        assert!(changed.is_none());
        let again = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 1".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert!(Arc::ptr_eq(&bake, &again));
        drop((bake, again));
        // Once no holder is left, the new fingerprint empties the folder as usual.
        let bake = LodBake::open(
            &dimension,
            shape,
            100,
            10,
            || "seed 2".into(),
            DEFAULT_LIMIT,
        )
        .unwrap();
        assert_eq!(bake.grid(false, [0, 0], 4, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }

    #[test]
    fn empty_samples_are_not_baked() {
        let world = std::env::temp_dir().join(format!("horizon-lod-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let dimension = world.join("dimensions").join("minecraft").join("overworld");
        fs::create_dir_all(&dimension).unwrap();
        let bake = LodBake::open(
            &dimension,
            LevelShape::OVERWORLD,
            1,
            1,
            String::new,
            DEFAULT_LIMIT,
        )
        .unwrap();
        bake.put_grid(false, [0, 0], 16, 16, &vec![Column::default(); 256]);
        assert_eq!(bake.grid(false, [0, 0], 16, 16), None);
        drop(bake);
        fs::remove_dir_all(&world).unwrap();
    }
}
