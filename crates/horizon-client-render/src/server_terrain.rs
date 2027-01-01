//! Far terrain on servers: every chunk a server sends is kept as its
//! far-terrain summary (`lod::Column`s), on disk per server, world and
//! dimension, and drawn beyond the server's view distance on this visit and
//! the next ones. A server never sends its seed, so its
//! distant terrain can't be generated as a local world's is.
//!
//! The summaries live in Anvil region files (`r.X.Z.mca`, one NBT record a
//! chunk), under `server-terrain/<server>/<hashed seed>/<namespace>/<level>/`.
//! A chunk it doesn't have may be in the player's Bobby cache of the same
//! level (`Bobby`), only ever read.
use crate::{
    blocks::BlockFacts,
    chunk::Chunk,
    fast_hash::FxHashMap,
    lod::{Column, Span, Spans, Surface, state_kinds, summarize},
    streaming::{LodDetail, LodSampler, LodSource},
};
use horizon_core::position::ChunkPos;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use {
    horizon_core::nbt::{Limits, NamedTag, Tag},
    horizon_world::{
        DATA_VERSION,
        compression::Compression,
        region::{ChunkRecord, RegionFile},
        registry::BlockStateId,
    },
};

/// Bumped when the summary layout changes; older records are ignored.
const FORMAT: i32 = 1;
/// Decoded chunks kept in memory, and open region files.
const MAX_CHUNKS: usize = 8192;
const MAX_REGIONS: usize = 64;
/// The widest cell, in chunks, drawn from the chunks kept under it
/// (`Sampler::reduced_column`): its regions all stay open.
const MAX_KEPT_SIDE: i32 = 128;
const VALIDATION_CHUNKS: usize = 4;
const MISMATCHING_CHUNKS: usize = 3;
const SAMPLED_COLUMNS: usize = 64;
const MAX_MISMATCHING_COLUMNS: usize = 8;

type Columns = Arc<[Column; 256]>;

fn chunk_limit() -> usize {
    horizon_threads::memory_budget::scaled(MAX_CHUNKS, VALIDATION_CHUNKS)
}

/// The folder of a server's terrain: its address as typed, lowercased, with
/// the default port left out, and every character a file name can't hold
/// replaced (`play.example.net:25566` → `play.example.net_25566`).
pub fn server_folder(address: &str) -> String {
    let address = address.trim().to_ascii_lowercase();
    let address = address.strip_suffix(":25565").unwrap_or(&address);
    let name: String = address
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_matches('.');
    if name.is_empty() {
        "_".into()
    } else {
        name.into()
    }
}

/// `root/<server>/<seed>/<namespace>/<path>` for a level key
/// (`minecraft:overworld`) and the login's hashed seed, which keeps
/// the worlds behind one address (a proxy's servers, a reset) apart.
pub fn level_dir(root: &Path, address: &str, hashed_seed: i64, level: &str) -> PathBuf {
    root.join(server_folder(address))
        .join(hashed_seed.to_string())
        .join(level_path(level))
}

/// The official launcher's game folder (`HORIZON_MINECRAFT_DIR` if set),
/// where Bobby keeps its cache (`.bobby`): as
/// `horizon_prepare::artifacts::minecraft_dir` finds it, which this crate
/// can't depend on.
pub fn minecraft_dir() -> PathBuf {
    let home = || {
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        std::env::var_os(var).map_or_else(|| PathBuf::from("."), PathBuf::from)
    };
    if let Some(dir) = std::env::var_os("HORIZON_MINECRAFT_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        if let Ok(rest) = dir.strip_prefix("~") {
            return home().join(rest);
        }
        return dir;
    }
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/minecraft")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map_or_else(home, PathBuf::from)
            .join(".minecraft")
    } else {
        home().join(".minecraft")
    }
}

/// Bobby's folder of a level under `root` (`.bobby`), as Bobby leaves it on
/// disk: `<address as typed, ':' as '_'>/<hashed seed>/<namespace>/<path>`.
/// Names are compared without case, and `host` and `host_25565` both stand
/// for the default port: neither was seen, so both are taken.
pub fn bobby_level_dir(
    root: &Path,
    address: &str,
    hashed_seed: i64,
    level: &str,
) -> Option<PathBuf> {
    let typed = address.trim().replace(':', "_");
    let bare = typed.strip_suffix("_25565").unwrap_or(&typed);
    if bare.is_empty() {
        return None;
    }
    let names = [bare.to_owned(), format!("{bare}_25565")];
    let mut servers: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| names.iter().any(|n| n.eq_ignore_ascii_case(name)))
        })
        .map(|entry| entry.path())
        .collect();
    servers.sort();
    servers
        .into_iter()
        .map(|server| server.join(hashed_seed.to_string()).join(level_path(level)))
        .find(|dir| dir.is_dir())
}

/// `<namespace>/<path>` of a level key.
fn level_path(level: &str) -> PathBuf {
    let (namespace, path) = level.split_once(':').unwrap_or(("minecraft", level));
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
            .trim_matches('.')
            .to_owned()
    };
    let mut dir = PathBuf::from(clean(namespace));
    for part in path.split('/').map(clean).filter(|p| !p.is_empty()) {
        dir.push(part);
    }
    dir
}

struct Region {
    file: RegionFile,
    present: [bool; 1024],
}

/// Open region files by region; `None`: the file doesn't exist.
type Regions = FxHashMap<(i32, i32), Option<Region>>;

#[derive(Default)]
struct State {
    regions: Regions,
    /// Bobby's, opened read-only.
    bobby: Regions,
    /// `None`: the chunk isn't stored.
    chunks: FxHashMap<(i32, i32), Option<Columns>>,
    evidence: FxHashMap<(i32, i32), bool>,
    pending: Pending,
}

/// Observations awaiting validation. A player may never revisit enough of the
/// old world to decide. Keep the most recent observations within the space of
/// a decoded cache of ordinary chunks, counting extra span storage too.
/// The few comparisons that decide validation live separately in `evidence`.
#[derive(Default)]
struct Pending {
    chunks: FxHashMap<(i32, i32), (Columns, usize)>,
    order: VecDeque<(i32, i32)>,
    bytes: usize,
}

impl Pending {
    fn insert(&mut self, key: (i32, i32), columns: &Columns, limit: usize) {
        let bytes = size_of::<[Column; 256]>()
            + columns
                .iter()
                .map(|column| column.spans.spill_bytes())
                .sum::<usize>();
        if let Some((_, old)) = self.chunks.insert(key, (columns.clone(), bytes)) {
            self.bytes -= old;
            self.order.retain(|&at| at != key);
        }
        self.bytes += bytes;
        self.order.push_back(key);
        self.trim(limit);
    }

    fn discard(&mut self, key: (i32, i32)) {
        if let Some((_, bytes)) = self.chunks.remove(&key) {
            self.bytes -= bytes;
            self.order.retain(|&at| at != key);
        }
    }

    fn trim(&mut self, limit: usize) {
        while self.bytes > limit * size_of::<[Column; 256]>() {
            self.pop_front().expect("pending chunk");
        }
    }

    fn pop_front(&mut self) -> Option<((i32, i32), Columns)> {
        let key = self.order.pop_front()?;
        let (columns, bytes) = self.chunks.remove(&key).expect("pending chunk");
        self.bytes -= bytes;
        Some((key, columns))
    }
}

enum Source {
    Observed,
    Buffered,
    Bobby { kept: bool },
}

/// A saved full chunk with its stored light, or `None` (`save::decode_lit`
/// in the game).
pub type DecodeChunk = Box<dyn Fn(&NamedTag) -> Option<Chunk> + Send + Sync>;

/// The chunks the player's Bobby kept of the same level: vanilla chunk NBT
/// in region files, as Bobby leaves them on disk. Only ever read; a chunk
/// far terrain needs from there is kept in the level's own folder.
pub struct Bobby {
    dir: PathBuf,
    decode: DecodeChunk,
    /// `lod::state_kinds`, to summarize its chunks as loaded ones are.
    kinds: Vec<u8>,
}

impl Bobby {
    pub fn new(dir: PathBuf, decode: DecodeChunk, facts: &BlockFacts) -> Self {
        Self {
            dir,
            decode,
            kinds: state_kinds(facts),
        }
    }
}

/// One level's stored terrain, shared by the far-terrain threads. A chunk
/// it doesn't have comes from Bobby's cache.
pub struct ServerTerrain {
    dir: PathBuf,
    bobby: Option<Bobby>,
    state: Mutex<State>,
    warned: std::sync::atomic::AtomicBool,
    validate_cache: bool,
    validation_pending: AtomicBool,
    invalidated: AtomicBool,
    validation_accepted: AtomicBool,
}

impl ServerTerrain {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        Self::with_bobby(dir, None)
    }

    pub fn with_bobby(dir: PathBuf, bobby: Option<Bobby>) -> Arc<Self> {
        Self::with_bobby_and_validation(dir, bobby, false)
    }

    pub fn with_bobby_and_validation(
        dir: PathBuf,
        bobby: Option<Bobby>,
        validate_cache: bool,
    ) -> Arc<Self> {
        let validation_pending = validate_cache && (dir.is_dir() || bobby.is_some());
        Arc::new(Self {
            dir,
            bobby,
            state: Mutex::default(),
            warned: Default::default(),
            validate_cache,
            validation_pending: AtomicBool::new(validation_pending),
            invalidated: Default::default(),
            validation_accepted: Default::default(),
        })
    }

    pub fn invalidated(&self) -> bool {
        self.invalidated.load(Ordering::Relaxed)
    }

    pub fn validation_accepted(&self) -> bool {
        self.validation_accepted.load(Ordering::Acquire)
    }

    fn can_read(&self) -> bool {
        !self.invalidated() && !self.validation_pending.load(Ordering::Acquire)
    }

    /// Layers this local cache on top of `fallback` (for example a server's
    /// `horizon:lod` source): locally observed chunks win per chunk/column,
    /// while unobserved areas fall back to `fallback`.
    pub fn overlay(self: Arc<Self>, fallback: Arc<dyn LodSource>) -> Arc<dyn LodSource> {
        Arc::new(OverlaySource {
            local: self,
            fallback,
        })
    }

    /// The stored chunk nearest the middle of the `side` × `side` chunks
    /// from `(x, z)`, found in the region headers without reading any.
    #[cfg(test)]
    fn nearest(&self, x: i32, z: i32, side: i32) -> Option<(i32, i32)> {
        self.kept(x, z, side).1
    }

    /// How many of the `side` × `side` chunks from `(x, z)` are stored here
    /// or in Bobby's cache, and the one nearest their middle (`nearest`).
    fn kept(&self, x: i32, z: i32, side: i32) -> (usize, Option<(i32, i32)>) {
        let mut state = self.state.lock().unwrap();
        let middle = (x * 2 + side, z * 2 + side);
        let mut count = 0;
        let mut best: Option<(i64, (i32, i32))> = None;
        for rz in z >> 5..=(z + side - 1) >> 5 {
            for rx in x >> 5..=(x + side - 1) >> 5 {
                let mut present = region(&mut state.regions, &self.dir, (rx, rz))
                    .map_or([false; 1024], |r| r.present);
                if let Some(bobby) = &self.bobby
                    && let Some(theirs) = read_only(&mut state.bobby, &bobby.dir, (rx, rz))
                {
                    for (here, there) in present.iter_mut().zip(theirs.present) {
                        *here |= there;
                    }
                }
                for (i, _) in present.iter().enumerate().filter(|(_, p)| **p) {
                    let (cx, cz) = (rx * 32 + (i % 32) as i32, rz * 32 + (i / 32) as i32);
                    if cx < x || cz < z || cx >= x + side || cz >= z + side {
                        continue;
                    }
                    count += 1;
                    let (dx, dz) = (
                        i64::from(cx * 2 + 1 - middle.0),
                        i64::from(cz * 2 + 1 - middle.1),
                    );
                    let distance = dx * dx + dz * dz;
                    if best.is_none_or(|(d, _)| distance < d) {
                        best = Some((distance, (cx, cz)));
                    }
                }
            }
        }
        (count, best.map(|(_, chunk)| chunk))
    }

    /// A stored chunk's columns, else Bobby's (kept here from then on).
    pub fn chunk(&self, x: i32, z: i32) -> Option<Columns> {
        if self.invalidated() || self.validation_pending.load(Ordering::Acquire) {
            return None;
        }
        if let Some(known) = self.state.lock().unwrap().chunks.get(&(x, z)) {
            return known.clone();
        }
        let columns = self.stored(x, z).or_else(|| self.bobby_chunk(x, z));
        let mut state = self.state.lock().unwrap();
        if self.invalidated() {
            return None;
        }
        // Stored by another thread meanwhile (`write`): that, newer than
        // what was read here.
        if let Some(Some(stored)) = state.chunks.get(&(x, z)) {
            return Some(stored.clone());
        }
        remember(&mut state, (x, z), columns.clone());
        columns
    }

    /// The chunk's record in the level's own folder; one of another game
    /// version or layout is none.
    fn stored(&self, x: i32, z: i32) -> Option<Columns> {
        let record = {
            let mut state = self.state.lock().unwrap();
            if self.invalidated() {
                return None;
            }
            read(
                region(&mut state.regions, &self.dir, (x >> 5, z >> 5)),
                x,
                z,
            )
        }?;
        record
            .nbt(Limits::default())
            .ok()
            .and_then(|root| decode(&root.tag))
    }

    /// A chunk in Bobby's cache, summarized and kept here. One of another
    /// game version, or that doesn't decode, is none.
    fn bobby_chunk(&self, x: i32, z: i32) -> Option<Columns> {
        let bobby = self.bobby.as_ref()?;
        let (record, kept) = {
            let mut state = self.state.lock().unwrap();
            if self.invalidated() {
                return None;
            }
            let key = (x >> 5, z >> 5);
            let kept =
                region(&mut state.regions, &self.dir, key).is_some_and(|r| r.present[slot(x, z)]);
            (
                read(read_only(&mut state.bobby, &bobby.dir, key), x, z),
                kept,
            )
        };
        let record = record?;
        let root = record.nbt(Limits::default()).ok()?;
        if root.tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION)) {
            return None;
        }
        let chunk = (bobby.decode)(&root).filter(|chunk| (chunk.x, chunk.z) == (x, z))?;
        let columns = summarize(&chunk, &bobby.kinds);
        // A seedless cache cannot be changed until the server has accepted it.
        if !self.validation_pending.load(Ordering::Acquire)
            && let Err(e) = self.write((x, z), &columns, Source::Bobby { kept })
        {
            self.warn_once(&e);
        }
        Some(columns)
    }

    /// A chunk couldn't be kept (disk full, a folder it can't write): said
    /// once a level, not for every chunk after.
    fn warn_once(&self, error: &std::io::Error) {
        if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::warn!("Horizon: far terrain can't keep the server's chunks: {error}");
        }
    }

    /// Keep a chunk's columns, unless they are what is stored already.
    pub fn store(&self, key: (i32, i32), columns: &Columns) -> std::io::Result<()> {
        if self.invalidated() {
            return Ok(());
        }
        let known = self.state.lock().unwrap().chunks.get(&key).cloned();
        let old = known.unwrap_or_else(|| {
            let old = self.stored(key.0, key.1).or_else(|| {
                self.validate_cache
                    .then(|| self.bobby_chunk(key.0, key.1))
                    .flatten()
            });
            let mut state = self.state.lock().unwrap();
            if !state.chunks.contains_key(&key) {
                remember(&mut state, key, old.clone());
            }
            old
        });
        let mut state = self.state.lock().unwrap();
        if self.invalidated() {
            return Ok(());
        }
        let validating = self.validation_pending.load(Ordering::Acquire);
        if validating {
            if let Some(matches) = old.as_ref().and_then(|old| compare_columns(old, columns)) {
                state.evidence.entry(key).or_insert(matches);
            }
            if state.evidence.len() < VALIDATION_CHUNKS {
                state.pending.insert(key, columns, chunk_limit());
                return Ok(());
            }
            if state.evidence.values().filter(|matches| !**matches).count() >= MISMATCHING_CHUNKS {
                drop(state);
                self.invalidate_cache();
                return Ok(());
            }
            self.validation_pending.store(false, Ordering::Release);
            self.validation_accepted.store(true, Ordering::Release);
        }
        // Cancel even an in-flight flush of this key, including when the latest
        // observation restores the original on-disk value. Compare against what
        // is resident *now*: a flush may have completed while we were sampling.
        state.pending.discard(key);
        let current = state.chunks.get(&key).cloned().flatten();
        drop(state);
        let result = if current.as_ref() == Some(columns) {
            Ok(())
        } else {
            self.write(key, columns, Source::Observed)
        };
        if validating {
            return result.and(self.flush_pending());
        }
        result
    }

    /// The coordinator drains details even when no new chunks arrive.
    fn trim_caches(&self) {
        let limit = chunk_limit();
        if limit < MAX_CHUNKS {
            let mut state = self.state.lock().unwrap();
            if state.chunks.len() > limit {
                state.chunks.clear();
            }
            state.pending.trim(limit);
        }
    }

    fn flush_pending(&self) -> std::io::Result<()> {
        let mut result = Ok(());
        loop {
            let (key, columns) = {
                let state = self.state.lock().unwrap();
                let Some(&key) = state.pending.order.front() else {
                    return result;
                };
                (key, state.pending.chunks[&key].0.clone())
            };
            // Compress outside the state lock. A bad region must not prevent
            // the rest of the queue from reaching disk.
            if let Err(error) = self.write(key, &columns, Source::Buffered) {
                result = result.and(Err(error));
            }
        }
    }

    fn invalidate_cache(&self) {
        let mut state = self.state.lock().unwrap();
        if self.invalidated() {
            return;
        }
        state.regions.clear();
        state.bobby.clear();
        state.chunks.clear();
        state.evidence.clear();
        state.pending = Pending::default();
        self.invalidated.store(true, Ordering::Release);
        drop(state);
        if let Err(error) = std::fs::remove_dir_all(&self.dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            self.warn_once(&error);
        }
    }

    /// Bobby imports never overwrite records another thread kept meanwhile.
    fn write(&self, (x, z): (i32, i32), columns: &Columns, source: Source) -> std::io::Result<()> {
        let root = NamedTag {
            name: "".into(),
            tag: encode(x, z, columns),
        };
        let record = ChunkRecord::from_nbt(&root, Compression::Zlib, now(), Limits::default());
        let mut state = self.state.lock().unwrap();
        if self.invalidated() {
            return Ok(());
        }
        if self.validation_pending.load(Ordering::Acquire) {
            state.pending.insert((x, z), columns, chunk_limit());
            return Ok(());
        }
        if matches!(source, Source::Buffered) {
            // After acceptance there are no more insertions. If a newer store
            // or a budget trim removed our entry while we encoded it, skip it.
            if state.pending.order.front() != Some(&(x, z)) {
                return Ok(());
            }
            state.pending.pop_front();
        }
        let record = record?;
        let key = (x >> 5, z >> 5);
        if let Source::Bobby { kept } = source
            && (matches!(state.chunks.get(&(x, z)), Some(Some(_)))
                || (!kept
                    && region(&mut state.regions, &self.dir, key)
                        .is_some_and(|r| r.present[slot(x, z)])))
        {
            return Ok(());
        }
        if region(&mut state.regions, &self.dir, key).is_none() {
            std::fs::create_dir_all(&self.dir)?;
            let file = RegionFile::open_writable(region_path(&self.dir, key), true)?;
            state.regions.insert(key, Some(Region::new(file)));
        }
        let region = region(&mut state.regions, &self.dir, key).expect("region just opened");
        region.file.write(ChunkPos::new(x, z), &record)?;
        // The handle reads the chunk from here on, whether or not the flush
        // below gets its header into the file: a later flush of the region
        // writes it with the next chunk's.
        region.present[slot(x, z)] = true;
        // A cache: the header reaches the file now, not at a sync, so the
        // chunk is there after a quit that skips the drop.
        let flushed = region.file.flush();
        remember(&mut state, (x, z), Some(columns.clone()));
        flushed
    }
}

fn compare_columns(old: &Columns, current: &Columns) -> Option<bool> {
    // Compare 64 columns, including height, top state, and biome. Four distinct
    // overlaps decide the cache. One or two edited chunks can differ widely,
    // so three mismatching chunks reject it while four overlaps accept it.
    let mut mismatches = 0;
    let mut sampled = 0;
    for (old, current) in old.iter().zip(current.iter()) {
        if old.surface.is_none() && current.surface.is_none() {
            continue;
        }
        sampled += 1;
        mismatches += usize::from(match (old.surface, current.surface) {
            (Some(old), Some(current)) => {
                (old.height - current.height).abs() > 4
                    || old.state != current.state
                    || old.biome != current.biome
            }
            (None, None) => false,
            _ => true,
        });
    }
    (sampled >= SAMPLED_COLUMNS).then_some(mismatches <= MAX_MISMATCHING_COLUMNS)
}

fn region_path(dir: &Path, (rx, rz): (i32, i32)) -> PathBuf {
    dir.join(format!("r.{rx}.{rz}.mca"))
}

/// A region of `dir`, opened on first use.
fn region<'a>(regions: &'a mut Regions, dir: &Path, key: (i32, i32)) -> Option<&'a mut Region> {
    open(regions, key, || {
        RegionFile::open_writable(region_path(dir, key), false)
    })
}

/// A region of Bobby's `dir`, opened for reading only.
fn read_only<'a>(regions: &'a mut Regions, dir: &Path, key: (i32, i32)) -> Option<&'a mut Region> {
    open(regions, key, || RegionFile::open(region_path(dir, key)))
}

fn open(
    regions: &mut Regions,
    key: (i32, i32),
    file: impl FnOnce() -> std::io::Result<RegionFile>,
) -> Option<&mut Region> {
    if !regions.contains_key(&key) {
        if regions.len() >= MAX_REGIONS {
            regions.clear();
        }
        regions.insert(key, file().ok().map(Region::new));
    }
    regions.get_mut(&key)?.as_mut()
}

fn read(region: Option<&mut Region>, x: i32, z: i32) -> Option<ChunkRecord> {
    let region = region.filter(|r| r.present[slot(x, z)])?;
    region.file.read(ChunkPos::new(x, z)).ok().flatten()
}

impl Region {
    fn new(file: RegionFile) -> Self {
        let mut present = [false; 1024];
        for (pos, _) in file.chunks() {
            present[slot(pos.x, pos.z)] = true;
        }
        Self { file, present }
    }
}

fn slot(x: i32, z: i32) -> usize {
    (x & 31) as usize + (z & 31) as usize * 32
}

fn remember(state: &mut State, key: (i32, i32), columns: Option<Columns>) {
    if state.chunks.len() >= chunk_limit() {
        state.chunks.clear();
    }
    state.chunks.insert(key, columns);
}

fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}

/// The columns as one int array: per column a surface (`0`, or `1`, height,
/// state, water flag, water height, water state, biome), the span count, and
/// three ints a span (min and max, state, biome and light).
fn encode(x: i32, z: i32, columns: &[Column; 256]) -> Tag {
    let mut ints = Vec::with_capacity(256 * 8);
    for column in columns {
        match column.surface {
            None => ints.push(0),
            Some(s) => {
                let (water, water_height, water_state) = s
                    .water
                    .map_or((0, 0, 0), |(h, state)| (1, h, state.0 as i32));
                ints.extend([
                    1,
                    s.height,
                    s.state.0 as i32,
                    water,
                    water_height,
                    water_state,
                    i32::from(s.biome),
                ]);
            }
        }
        ints.push(column.spans.len() as i32);
        for span in &column.spans {
            ints.extend([
                i32::from(span.min as u16) << 16 | i32::from(span.max as u16),
                span.state.0 as i32,
                i32::from(span.biome) << 16 | i32::from(span.light),
            ]);
        }
    }
    Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("HorizonFarTerrain", Tag::Int(FORMAT)),
        ("xPos", Tag::Int(x)),
        ("zPos", Tag::Int(z)),
        ("columns", Tag::IntArray(ints)),
    ])
}

/// `encode`'s columns, or `None` for a record of another game version or
/// layout (their block states and biomes are numbered differently).
fn decode(tag: &Tag) -> Option<Columns> {
    if tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION))
        || tag.get("HorizonFarTerrain") != Some(&Tag::Int(FORMAT))
    {
        return None;
    }
    let Some(Tag::IntArray(ints)) = tag.get("columns") else {
        return None;
    };
    let mut ints = ints.iter().copied();
    let mut next = || ints.next();
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    for column in &mut columns {
        column.surface = match next()? {
            0 => None,
            1 => {
                let height = next()?;
                let state = BlockStateId(next()? as u32);
                let water = next()?;
                let water_height = next()?;
                let water_state = BlockStateId(next()? as u32);
                let biome = next()? as u16;
                Some(Surface {
                    height,
                    state,
                    water: (water != 0).then_some((water_height, water_state)),
                    biome,
                })
            }
            _ => return None,
        };
        let count = usize::try_from(next()?).ok().filter(|&n| n <= 4096)?;
        column.spans = Spans::with_capacity(count);
        for _ in 0..count {
            let range = next()?;
            let state = BlockStateId(next()? as u32);
            let material = next()?;
            column.spans.push(Span {
                min: (range >> 16) as i16,
                max: range as i16,
                state,
                biome: (material >> 16) as u16,
                light: material as u16,
            });
        }
    }
    next().is_none().then(|| Arc::new(columns))
}

impl LodSource for ServerTerrain {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(Sampler {
            terrain: self,
            details: Vec::new(),
        })
    }
    fn keeps_observed(&self) -> bool {
        true
    }
    fn invalidated(&self) -> bool {
        self.invalidated()
    }
    fn validation_accepted(&self) -> bool {
        self.validation_accepted()
    }
}

struct Sampler {
    terrain: Arc<ServerTerrain>,
    details: Vec<LodDetail>,
}

impl LodSampler for Sampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Self {
            terrain: self.terrain.clone(),
            details: Vec::new(),
        }))
    }
    /// Stored chunks come back whole; the others are known empty.
    fn request_detail(&mut self, chunks: &[(i32, i32)], _center: [i32; 2]) {
        for &(x, z) in chunks {
            let columns = self
                .terrain
                .chunk(x, z)
                .unwrap_or_else(|| Arc::new(std::array::from_fn(|_| Column::default())));
            self.details.push(((x, z), columns));
        }
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        self.terrain.trim_caches();
        std::mem::take(&mut self.details)
    }
    fn observed(&mut self, key: (i32, i32), columns: &Columns) {
        if let Err(e) = self.terrain.store(key, columns) {
            self.terrain.warn_once(&e);
        }
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        self.terrain
            .chunk(x >> 4, z >> 4)
            .map(|c| c[((z & 15) * 16 + (x & 15)) as usize].clone())
            .unwrap_or_default()
    }
    /// A cell of `width` blocks from one stored chunk: its own area up to a
    /// chunk, else the stored chunk nearest the cell's middle (the server
    /// sent only the chunks a player came near), when most of the cell is
    /// stored.
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        if width <= 16 {
            let Some(chunk) = self.terrain.chunk(x >> 4, z >> 4) else {
                return Column::default();
            };
            let width = width.max(1) as usize;
            let lx = (x & 15) as usize & !(width - 1);
            let lz = (z & 15) as usize & !(width - 1);
            return Column::reduced(&chunk, lx, lz, width);
        }
        // Only over a cell the server sent most of, as `Column::reduced`
        // keeps what fills half a cell: one chunk drawn as a whole cell stood
        // as a flat slab far wider than anything seen there, until finer
        // tiles replaced it with the nothing they know of.
        let side = width >> 4;
        // Wider cells are never mostly sent, and counting them would open
        // thousands of region files.
        if side > MAX_KEPT_SIDE {
            return Column::default();
        }
        let (count, nearest) = self.terrain.kept(x >> 4, z >> 4, side);
        (count * 2 >= (side * side) as usize)
            .then(|| nearest.and_then(|(cx, cz)| self.terrain.chunk(cx, cz)))
            .flatten()
            .map(|chunk| Column::reduced(&chunk, 0, 0, 16))
            .unwrap_or_default()
    }
}

struct OverlaySource {
    local: Arc<ServerTerrain>,
    fallback: Arc<dyn LodSource>,
}

impl LodSource for OverlaySource {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(OverlaySampler {
            local: self.local.clone(),
            fallback: self.fallback.clone().sampler(),
            details: Vec::new(),
        })
    }
    fn keeps_observed(&self) -> bool {
        self.local.keeps_observed()
    }
    fn invalidated(&self) -> bool {
        self.local.invalidated()
    }
    fn validation_accepted(&self) -> bool {
        self.local.validation_accepted()
    }
    fn waiting_samplers(&self) -> Option<usize> {
        self.fallback.waiting_samplers()
    }
}

struct OverlaySampler {
    local: Arc<ServerTerrain>,
    fallback: Box<dyn LodSampler>,
    details: Vec<LodDetail>,
}

impl OverlaySampler {
    fn grid_fine(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
        let total = side * side;
        if !self.local.can_read() {
            return self.fallback.grid(x, z, stride, side);
        }
        let width = stride.max(1) as usize;
        let mut cached_key: Option<(i32, i32)> = None;
        let mut cached_chunk: Option<Columns> = None;
        let mut local_cols: Option<Vec<Option<Column>>> = None;
        let mut local_count = 0usize;

        for dz in 0..side {
            let wz = z + dz as i32 * stride;
            let cz = wz >> 4;
            let lz = (wz & 15) as usize & !(width - 1);
            for dx in 0..side {
                let wx = x + dx as i32 * stride;
                let cx = wx >> 4;
                if cached_key != Some((cx, cz)) {
                    cached_key = Some((cx, cz));
                    cached_chunk = self.local.chunk(cx, cz);
                }
                if let Some(chunk) = &cached_chunk {
                    let col = if width == 1 {
                        chunk[((wz & 15) * 16 + (wx & 15)) as usize].clone()
                    } else {
                        let lx = (wx & 15) as usize & !(width - 1);
                        Column::reduced(chunk, lx, lz, width)
                    };
                    let cols = local_cols.get_or_insert_with(|| vec![None; total]);
                    cols[dz * side + dx] = Some(col);
                    local_count += 1;
                }
            }
        }

        let Some(local_cols) = local_cols else {
            return self.fallback.grid(x, z, stride, side);
        };
        if local_count == total {
            return local_cols
                .into_iter()
                .map(|c| c.expect("all cells present locally"))
                .collect();
        }
        let mut columns = self.fallback.grid(x, z, stride, side);
        if columns.len() != total {
            return columns;
        }
        for (dst, local) in columns.iter_mut().zip(local_cols) {
            if let Some(col) = local {
                *dst = col;
            }
        }
        columns
    }

    fn grid_coarse(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
        let side_chunks = stride >> 4;
        if !self.local.can_read() || side_chunks > MAX_KEPT_SIDE {
            return self.fallback.grid(x, z, stride, side);
        }
        let total = side * side;
        let needed = (side_chunks * side_chunks) as usize;
        let mut local_cols: Option<Vec<Option<Column>>> = None;
        let mut local_count = 0usize;

        for dz in 0..side {
            let cz = (z + dz as i32 * stride) >> 4;
            for dx in 0..side {
                let cx = (x + dx as i32 * stride) >> 4;
                let (count, nearest) = self.local.kept(cx, cz, side_chunks);
                if count * 2 >= needed
                    && let Some(chunk) = nearest.and_then(|(nx, nz)| self.local.chunk(nx, nz))
                {
                    let cols = local_cols.get_or_insert_with(|| vec![None; total]);
                    cols[dz * side + dx] = Some(Column::reduced(&chunk, 0, 0, 16));
                    local_count += 1;
                }
            }
        }

        let Some(local_cols) = local_cols else {
            return self.fallback.grid(x, z, stride, side);
        };
        if local_count == total {
            return local_cols
                .into_iter()
                .map(|c| c.expect("all cells present locally"))
                .collect();
        }
        let mut columns = self.fallback.grid(x, z, stride, side);
        if columns.len() != total {
            return columns;
        }
        for (dst, local) in columns.iter_mut().zip(local_cols) {
            if let Some(col) = local {
                *dst = col;
            }
        }
        columns
    }
}

impl LodSampler for OverlaySampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Self {
            local: self.local.clone(),
            fallback: self.fallback.fork()?,
            details: Vec::new(),
        }))
    }
    fn set_stop(&mut self, stop: &Arc<std::sync::atomic::AtomicBool>) {
        self.fallback.set_stop(stop);
    }
    fn rest(&mut self) {
        self.fallback.rest();
    }
    /// Emit only locally present chunks; missing ones stay forwarded so the
    /// fallback's sampled columns are never wiped with empty defaults.
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        let mut missing = Vec::new();
        for &(x, z) in chunks {
            if let Some(columns) = self.local.chunk(x, z) {
                self.details.push(((x, z), columns));
            } else {
                missing.push((x, z));
            }
        }
        if !missing.is_empty() {
            self.fallback.request_detail(&missing, center);
        }
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        self.local.trim_caches();
        let mut details = std::mem::take(&mut self.details);
        details.extend(self.fallback.drain_details());
        details
    }
    fn observed(&mut self, key: (i32, i32), columns: &Columns) {
        if let Err(e) = self.local.store(key, columns) {
            self.local.warn_once(&e);
        }
        self.fallback.observed(key, columns);
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.fallback.set_approximate(approximate);
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        if let Some(chunk) = self.local.chunk(x >> 4, z >> 4) {
            return chunk[((z & 15) * 16 + (x & 15)) as usize].surface;
        }
        self.fallback.sample(x, z)
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        if let Some(chunk) = self.local.chunk(x >> 4, z >> 4) {
            return chunk[((z & 15) * 16 + (x & 15)) as usize].clone();
        }
        self.fallback.column(x, z)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        if width <= 16 {
            if let Some(chunk) = self.local.chunk(x >> 4, z >> 4) {
                let width = width.max(1) as usize;
                let lx = (x & 15) as usize & !(width - 1);
                let lz = (z & 15) as usize & !(width - 1);
                return Column::reduced(&chunk, lx, lz, width);
            }
            return self.fallback.reduced_column(x, z, width);
        }
        let side = width >> 4;
        if self.local.can_read() && side <= MAX_KEPT_SIDE {
            let (count, nearest) = self.local.kept(x >> 4, z >> 4, side);
            if count * 2 >= (side * side) as usize
                && let Some(chunk) = nearest.and_then(|(cx, cz)| self.local.chunk(cx, cz))
            {
                return Column::reduced(&chunk, 0, 0, 16);
            }
        }
        self.fallback.reduced_column(x, z, width)
    }
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
        if side == 0 {
            return Vec::new();
        }
        if stride <= 16 {
            self.grid_fine(x, z, stride, side)
        } else {
            self.grid_coarse(x, z, stride, side)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Columns {
        Arc::new(std::array::from_fn(|i| {
            if i % 3 == 0 {
                return Column::default();
            }
            Column {
                surface: Some(Surface {
                    height: 63 + i as i32 % 7,
                    state: BlockStateId(9 + i as u32),
                    water: (i % 2 == 0).then_some((62, BlockStateId(86))),
                    biome: (i % 5) as u16,
                }),
                spans: vec![
                    Span {
                        min: -64,
                        max: 40,
                        state: BlockStateId(1),
                        biome: 3,
                        light: 0,
                    },
                    Span {
                        min: 40,
                        max: 63 + i as i16 % 7,
                        state: BlockStateId(9),
                        biome: 7,
                        light: 0xF0,
                    },
                ]
                .into(),
            }
        }))
    }

    fn different_columns() -> Columns {
        let mut columns = (*columns()).clone();
        for column in &mut columns {
            if let Some(surface) = &mut column.surface {
                surface.height += 20;
            }
        }
        Arc::new(columns)
    }

    fn store_four(terrain: &ServerTerrain, columns: &Columns) {
        for x in 0..4 {
            terrain.store((x, 0), columns).unwrap();
        }
    }

    #[test]
    fn columns_survive_their_encoding() {
        let columns = columns();
        assert_eq!(decode(&encode(3, -4, &columns)), Some(columns));
    }

    #[test]
    fn records_of_another_version_are_ignored() {
        let mut tag = encode(0, 0, &columns());
        if let Tag::Compound(map) = &mut tag {
            map.insert("DataVersion".into(), Tag::Int(DATA_VERSION - 1));
        }
        assert_eq!(decode(&tag), None);
    }

    #[test]
    fn server_folders_are_plain_names() {
        assert_eq!(server_folder("Play.Example.net"), "play.example.net");
        assert_eq!(server_folder("play.example.net:25565"), "play.example.net");
        assert_eq!(
            server_folder("play.example.net:25566"),
            "play.example.net_25566"
        );
        assert_eq!(server_folder("[::1]:25570"), "___1__25570");
        assert_eq!(server_folder("../.."), "_");
        assert_eq!(
            level_dir(Path::new("/c"), "a", -7, "minecraft:the_nether"),
            Path::new("/c/a/-7/minecraft/the_nether")
        );
        assert_eq!(
            level_dir(Path::new("/c"), "a", 0, "mod:../../x"),
            Path::new("/c/a/0/mod/x")
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn stored_chunks_come_back_after_a_restart() {
        let dir = scratch("server-terrain");
        let columns = columns();
        {
            let terrain = ServerTerrain::new(dir.clone());
            assert_eq!(terrain.chunk(-33, 5), None);
            terrain.store((-33, 5), &columns).unwrap();
        }
        let terrain = ServerTerrain::new(dir.clone());
        assert_eq!(terrain.chunk(-33, 5), Some(columns.clone()));
        assert_eq!(terrain.nearest(-64, 0, 64), Some((-33, 5)));
        assert_eq!(terrain.nearest(-32, 0, 64), None);
        let mut sampler = terrain.clone().sampler();
        assert_eq!(sampler.sample(-33 * 16 + 1, 5 * 16), columns[1].surface);
        assert_eq!(sampler.column(0, 0), Column::default());
        // One chunk doesn't stand for a far cell of 64 × 64.
        assert_eq!(sampler.reduced_column(-64 * 16, 0, 1024), Column::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn matching_rejoin_keeps_a_seedless_cache() {
        let dir = scratch("server-terrain-match");
        let columns = columns();
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        store_four(&terrain, &columns);
        drop(terrain);

        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        assert!(terrain.chunk(0, 0).is_none());
        store_four(&terrain, &columns);
        assert!(!terrain.invalidated());
        assert!(terrain.chunk(0, 0).is_some());
        assert!(dir.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn different_seedless_world_drops_the_cache_after_three_chunks() {
        let dir = scratch("server-terrain-mismatch");
        let columns = columns();
        let different = different_columns();
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        store_four(&terrain, &columns);
        drop(terrain);

        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        terrain.store((0, 0), &different).unwrap();
        assert!(!terrain.invalidated());
        terrain.store((1, 0), &different).unwrap();
        terrain.store((2, 0), &different).unwrap();
        terrain.store((3, 0), &different).unwrap();
        assert!(terrain.invalidated());
        assert!(!dir.exists());
        terrain.store((4, 0), &columns).unwrap();
        assert!(terrain.chunk(0, 0).is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn surface_state_changes_reject_same_height_worlds() {
        let dir = scratch("server-terrain-state-mismatch");
        let original = columns();
        let mut changed = (*original).clone();
        for column in &mut changed {
            if let Some(surface) = &mut column.surface {
                surface.state = BlockStateId(surface.state.0 + 1);
            }
        }
        let changed = Arc::new(changed);
        let terrain = ServerTerrain::new(dir.clone());
        store_four(&terrain, &original);
        drop(terrain);
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        for x in 0..4 {
            terrain.store((x, 0), &changed).unwrap();
        }
        assert!(terrain.invalidated());
        assert!(!dir.exists());
    }

    #[test]
    fn edited_chunks_are_tolerated_when_most_overlaps_match() {
        let dir = scratch("server-terrain-edits");
        let original = columns();
        let edited = different_columns();
        let terrain = ServerTerrain::new(dir.clone());
        store_four(&terrain, &original);
        drop(terrain);
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        terrain.store((0, 0), &edited).unwrap();
        terrain.store((1, 0), &edited).unwrap();
        terrain.store((2, 0), &original).unwrap();
        terrain.store((3, 0), &original).unwrap();
        assert!(!terrain.invalidated());
        assert!(terrain.validation_accepted());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unmatched_chunks_do_not_end_validation_or_write() {
        let dir = scratch("server-terrain-no-overlap");
        let original = columns();
        let terrain = ServerTerrain::new(dir.clone());
        store_four(&terrain, &original);
        drop(terrain);
        let before = std::fs::read_dir(&dir).unwrap().count();
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        terrain.store((20, 0), &original).unwrap();
        assert!(!terrain.validation_accepted());
        assert!(terrain.chunk(20, 0).is_none());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_smaller_budget_keeps_recent_observations_and_the_validation_evidence() {
        let dir = scratch("server-terrain-validation-budget");
        let original = columns();
        let edited = different_columns();
        store_four(&ServerTerrain::new(dir.clone()), &original);
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        terrain.store((0, 0), &original).unwrap();
        for x in 10..=12 {
            terrain.store((x, 0), &original).unwrap();
        }
        terrain.store((10, 0), &edited).unwrap();
        // Only two summaries fit now. The edit is newer than 11 and 12.
        terrain.state.lock().unwrap().pending.trim(2);
        assert!(!terrain.validation_accepted());
        assert!(ServerTerrain::new(dir.clone()).chunk(10, 0).is_none());
        // The match at 0 still counts even though its summary is gone.
        for x in 1..4 {
            terrain.store((x, 0), &original).unwrap();
        }
        assert!(terrain.validation_accepted());
        drop(terrain);
        let reopened = ServerTerrain::new(dir.clone());
        assert_eq!(reopened.chunk(10, 0), Some(edited));
        assert_eq!(reopened.chunk(11, 0), None);
        assert_eq!(reopened.chunk(12, 0), Some(original));
        drop(reopened);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_observation_wins_while_a_buffered_chunk_is_being_encoded() {
        let dir = scratch("server-terrain-flush-race");
        let terrain = ServerTerrain::new(dir.clone());
        let stale = columns();
        let newer = different_columns();
        // Pause the flusher after taking its snapshot, then evict the new
        // observation from memory to exercise the durable ordering guarantee.
        terrain
            .state
            .lock()
            .unwrap()
            .pending
            .insert((3, 0), &stale, 1);
        terrain.store((3, 0), &newer).unwrap();
        terrain.state.lock().unwrap().chunks.clear();
        terrain.write((3, 0), &stale, Source::Buffered).unwrap();
        drop(terrain);
        assert_eq!(ServerTerrain::new(dir.clone()).chunk(3, 0), Some(newer));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_region_does_not_discard_later_pending_chunks() {
        let dir = scratch("server-terrain-flush-error");
        let original = columns();
        store_four(&ServerTerrain::new(dir.clone()), &original);
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        std::fs::create_dir(region_path(&dir, (1, 0))).unwrap();
        terrain.store((32, 0), &original).unwrap();
        terrain.store((64, 0), &original).unwrap();
        for x in 0..3 {
            terrain.store((x, 0), &original).unwrap();
        }
        assert!(terrain.store((3, 0), &original).is_err());
        drop(terrain);
        assert_eq!(ServerTerrain::new(dir.clone()).chunk(64, 0), Some(original));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_budget_counts_heap_storage_even_when_spans_have_spare_capacity() {
        let mut pending = Pending::default();
        let first = columns();
        let weak = Arc::downgrade(&first);
        pending.insert((0, 0), &first, 2);
        drop(first);
        let mut second = columns();
        Arc::make_mut(&mut second)[0].spans.reserve(32);
        pending.insert((1, 0), &second, 2);
        assert!(weak.upgrade().is_none(), "the oldest summary was released");
        assert_eq!(pending.pop_front(), Some(((1, 0), second)));
    }

    #[test]
    fn duplicate_overlap_does_not_validate() {
        let dir = scratch("server-terrain-duplicate");
        let columns = columns();
        let terrain = ServerTerrain::new(dir.clone());
        store_four(&terrain, &columns);
        drop(terrain);
        let terrain = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        for _ in 0..4 {
            terrain.store((0, 0), &columns).unwrap();
        }
        assert!(!terrain.validation_accepted());
        assert!(terrain.chunk(0, 0).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wide_cells_are_drawn_where_most_of_them_was_kept() {
        let dir = scratch("server-terrain-wide");
        let columns = columns();
        let terrain = ServerTerrain::new(dir.clone());
        let mut sampler = terrain.clone().sampler();
        // A cell of 4 × 4 chunks, and a chunk of it kept.
        terrain.store((2, 1), &columns).unwrap();
        assert_eq!(sampler.reduced_column(0, 0, 64), Column::default());
        for (x, z) in [(0, 0), (1, 0), (2, 0), (3, 0), (0, 1), (1, 1)] {
            terrain.store((x, z), &columns).unwrap();
            assert_eq!(sampler.reduced_column(0, 0, 64), Column::default());
        }
        // Half of it: drawn from the kept chunk nearest its middle.
        terrain.store((2, 2), &columns).unwrap();
        assert_eq!(
            sampler.reduced_column(0, 0, 64),
            Column::reduced(&columns, 0, 0, 16)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Far terrain samples a cell before the server sent its chunk, then
    /// again once it is kept: nothing remembers the empty sample.
    #[test]
    fn a_chunk_kept_after_an_empty_sample_is_sampled_next_time() {
        let dir = scratch("server-terrain-late");
        let columns = columns();
        let terrain = ServerTerrain::new(dir.clone());
        let mut sampler = terrain.clone().sampler();
        let mut other = sampler.fork().expect("a sampling thread's own");
        for width in [1, 4, 16] {
            assert_eq!(other.reduced_column(-16, 32, width), Column::default());
        }
        assert_eq!(other.grid(-16, 32, 1, 16), vec![Column::default(); 256]);
        // `Job::Observe` stores it on the far-terrain worker.
        sampler.observed((-1, 2), &columns);
        assert_eq!(other.grid(-16, 32, 1, 16), columns.to_vec());
        assert_eq!(
            other.reduced_column(-16, 32, 16),
            Column::reduced(&columns, 0, 0, 16)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bobby_folders_follow_the_address_as_typed() {
        let root = scratch("bobby-folders");
        for dir in [
            "127.0.0.1/-9030034075591913594/minecraft/overworld",
            "127.0.0.1/-9030034075591913594/minecraft/the_nether",
            "127.0.0.1/4696776658964135993/minecraft/overworld",
            "localhost_25566/-7181178862026813658/minecraft/overworld",
            "Play.Example.net_25565/5/minecraft/overworld",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let find = |address: &str, seed: i64, level: &str| {
            bobby_level_dir(&root, address, seed, level)
                .map(|dir| dir.strip_prefix(&root).unwrap().to_owned())
        };
        let overworld = "minecraft:overworld";
        let first = Some(PathBuf::from(
            "127.0.0.1/-9030034075591913594/minecraft/overworld",
        ));
        assert_eq!(find("127.0.0.1", -9030034075591913594, overworld), first);
        assert_eq!(
            find("127.0.0.1:25565", -9030034075591913594, overworld),
            first
        );
        assert_eq!(
            find("127.0.0.1", -9030034075591913594, "minecraft:the_nether"),
            Some(PathBuf::from(
                "127.0.0.1/-9030034075591913594/minecraft/the_nether"
            ))
        );
        assert_eq!(
            find("127.0.0.1", 4696776658964135993, overworld),
            Some(PathBuf::from(
                "127.0.0.1/4696776658964135993/minecraft/overworld"
            ))
        );
        let other_port = Some(PathBuf::from(
            "localhost_25566/-7181178862026813658/minecraft/overworld",
        ));
        assert_eq!(
            find("localhost:25566", -7181178862026813658, overworld),
            other_port
        );
        assert_eq!(
            find("LocalHost:25566", -7181178862026813658, overworld),
            other_port
        );
        assert_eq!(
            find("play.example.net", 5, overworld),
            Some(PathBuf::from(
                "Play.Example.net_25565/5/minecraft/overworld"
            ))
        );
        // Another world behind the address, another dimension, another port.
        assert_eq!(find("127.0.0.1", 1111, overworld), None);
        assert_eq!(
            find("127.0.0.1", -9030034075591913594, "minecraft:the_end"),
            None
        );
        assert_eq!(find("localhost", -7181178862026813658, overworld), None);
        assert_eq!(
            find("localhost:25567", -7181178862026813658, overworld),
            None
        );
        assert_eq!(find("", 0, overworld), None);
        assert_eq!(
            bobby_level_dir(&root.join("none"), "127.0.0.1", 0, overworld),
            None
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A Bobby-shaped region of chunk records, written with `version`.
    fn bobby_region(dir: &Path, chunks: &[(i32, i32)], version: i32) {
        std::fs::create_dir_all(dir).unwrap();
        let (rx, rz) = (chunks[0].0 >> 5, chunks[0].1 >> 5);
        let mut file = RegionFile::open_writable(region_path(dir, (rx, rz)), true).unwrap();
        for &(x, z) in chunks {
            let root = NamedTag {
                name: "".into(),
                tag: Tag::compound([
                    ("DataVersion", Tag::Int(version)),
                    ("Status", Tag::String("full".into())),
                    ("xPos", Tag::Int(x)),
                    ("zPos", Tag::Int(z)),
                ]),
            };
            let record = ChunkRecord::from_nbt(&root, Compression::Zlib, 0, Limits::default());
            file.write(ChunkPos::new(x, z), &record.unwrap()).unwrap();
        }
    }

    /// Stone from y 60 to 70 in every column (the game decodes vanilla chunk NBT
    /// with `save::decode_lit`; its palettes are tested there).
    fn stone(root: &NamedTag) -> Option<Chunk> {
        let (Some(Tag::Int(x)), Some(Tag::Int(z))) = (root.tag.get("xPos"), root.tag.get("zPos"))
        else {
            return None;
        };
        let mut chunk = Chunk::empty(*x, *z);
        for i in 0..256 {
            for y in 60..70 {
                chunk.set(i & 15, y, i >> 4, 1);
            }
        }
        Some(chunk)
    }

    #[test]
    fn chunks_only_bobby_has_are_read_once_and_kept() {
        let dir = scratch("server-terrain-bobby");
        let (own, theirs) = (dir.join("own"), dir.join("bobby"));
        bobby_region(&theirs, &[(-3, 5), (-2, 5), (-1, 6)], DATA_VERSION);
        bobby_region(&theirs.join("old"), &[(-3, 5)], DATA_VERSION - 1);
        let region = region_path(&theirs, (-1, 0));
        let before = std::fs::read(&region).unwrap();
        // State 0 air, state 1 a kept block (`lod::state_kinds`).
        let bobby = |dir: &Path| Bobby {
            dir: dir.to_owned(),
            decode: Box::new(stone),
            kinds: vec![4, 1],
        };
        let terrain = ServerTerrain::with_bobby(own.clone(), Some(bobby(&theirs)));
        // Counted for wide cells before they are read.
        assert_eq!(terrain.kept(-4, 4, 4), (3, Some((-3, 5))));
        let expected = summarize(
            &stone(&NamedTag {
                name: "".into(),
                tag: Tag::compound([("xPos", Tag::Int(-2)), ("zPos", Tag::Int(5))]),
            })
            .unwrap(),
            &[4, 1],
        );
        assert!(expected[0].surface.is_some());
        assert_eq!(terrain.chunk(-2, 5), Some(expected.clone()));
        assert_eq!(terrain.chunk(-2, 6), None);
        let mut sampler = terrain.clone().sampler();
        assert_eq!(sampler.column(-2 * 16 + 3, 5 * 16), expected[3]);
        drop(sampler);
        drop(terrain);
        // Kept in the level's own folder; Bobby's left as it was.
        let kept = ServerTerrain::new(own.clone());
        assert_eq!(kept.chunk(-2, 5), Some(expected));
        assert_eq!(kept.chunk(-3, 5), None);
        assert_eq!(std::fs::read(&region).unwrap(), before);
        // Another game version's chunk is none.
        let old = ServerTerrain::with_bobby(dir.join("own-old"), Some(bobby(&theirs.join("old"))));
        assert_eq!(old.chunk(-3, 5), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[derive(Default)]
    struct FakeRemoteState {
        grid_calls: usize,
        detail_requests: Vec<Vec<(i32, i32)>>,
        observed: Vec<(i32, i32)>,
        approximate: Vec<bool>,
        forks_left: usize,
        fail_grid: bool,
        details: Vec<LodDetail>,
    }

    struct FakeRemote {
        column: Column,
        waiting: Option<usize>,
        state: Mutex<FakeRemoteState>,
    }

    impl FakeRemote {
        fn new(state_id: u32, height: i32, waiting: Option<usize>, forks: usize) -> Arc<Self> {
            Arc::new(Self {
                column: Column {
                    surface: Some(Surface {
                        height,
                        state: BlockStateId(state_id),
                        water: None,
                        biome: 2,
                    }),
                    spans: vec![Span {
                        min: -64,
                        max: height as i16,
                        state: BlockStateId(state_id),
                        biome: 2,
                        light: 0xF0,
                    }]
                    .into(),
                },
                waiting,
                state: Mutex::new(FakeRemoteState {
                    forks_left: forks,
                    ..Default::default()
                }),
            })
        }
    }

    struct FakeRemoteSampler {
        source: Arc<FakeRemote>,
    }

    impl LodSource for FakeRemote {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(FakeRemoteSampler { source: self })
        }
        fn waiting_samplers(&self) -> Option<usize> {
            self.waiting
        }
    }

    impl LodSampler for FakeRemoteSampler {
        fn fork(&self) -> Option<Box<dyn LodSampler>> {
            let mut state = self.source.state.lock().unwrap();
            if state.forks_left == 0 {
                return None;
            }
            state.forks_left -= 1;
            Some(Box::new(Self {
                source: self.source.clone(),
            }))
        }
        fn request_detail(&mut self, chunks: &[(i32, i32)], _center: [i32; 2]) {
            self.source
                .state
                .lock()
                .unwrap()
                .detail_requests
                .push(chunks.to_vec());
        }
        fn drain_details(&mut self) -> Vec<LodDetail> {
            std::mem::take(&mut self.source.state.lock().unwrap().details)
        }
        fn observed(&mut self, key: (i32, i32), _columns: &Columns) {
            self.source.state.lock().unwrap().observed.push(key);
        }
        fn set_approximate(&mut self, approximate: bool) {
            self.source
                .state
                .lock()
                .unwrap()
                .approximate
                .push(approximate);
        }
        fn sample(&mut self, _x: i32, _z: i32) -> Option<Surface> {
            self.source.column.surface
        }
        fn grid(&mut self, _x: i32, _z: i32, _stride: i32, side: usize) -> Vec<Column> {
            let mut state = self.source.state.lock().unwrap();
            state.grid_calls += 1;
            if state.fail_grid {
                return Vec::new();
            }
            vec![self.source.column.clone(); side * side]
        }
    }

    #[test]
    fn overlay_local_chunks_override_fallback_and_unobserved_fall_back() {
        let dir = scratch("server-terrain-overlay-basic");
        let local_cols = columns();
        let terrain = ServerTerrain::new(dir.clone());
        // Store chunk (-1, 0) locally; chunk (0, 0) stays unobserved.
        // Note: index 0 in `columns()` is `Column::default()` (empty/void),
        // which must still win over the non-empty fallback.
        terrain.store((-1, 0), &local_cols).unwrap();

        let fallback = FakeRemote::new(99, 80, Some(16), 1);
        let overlay = terrain.overlay(fallback.clone());
        let mut sampler = overlay.sampler();

        // Local chunk wins (including empty column at local offset 0).
        assert_eq!(sampler.sample(-16, 0), None);
        assert_eq!(sampler.column(-16, 0), Column::default());
        assert_eq!(sampler.sample(-15, 0), local_cols[1].surface);
        // Unobserved chunk falls back to remote.
        assert_eq!(sampler.sample(0, 0), fallback.column.surface);
        assert_eq!(sampler.column(0, 0), fallback.column);

        // Fully-local level-0 grid returns directly without hitting fallback.
        let full_local = sampler.grid(-16, 0, 1, 16);
        assert_eq!(full_local, local_cols.to_vec());
        assert_eq!(fallback.state.lock().unwrap().grid_calls, 0);

        // Fully-unobserved grid delegates directly to fallback.
        let full_remote = sampler.grid(0, 0, 1, 16);
        assert_eq!(full_remote, vec![fallback.column.clone(); 256]);
        assert_eq!(fallback.state.lock().unwrap().grid_calls, 1);

        // Partially-observed grid (stride=2: covers chunks (-1,0) and (0,0) along x)
        // overrides local cells and keeps fallback for unobserved cells.
        let partial = sampler.grid(-16, 0, 2, 16);
        assert_eq!(partial.len(), 256);
        assert_eq!(fallback.state.lock().unwrap().grid_calls, 2);
        // dx=0 (wx=-16) is local chunk (-1, 0).
        assert_eq!(partial[0], Column::reduced(&local_cols, 0, 0, 2));
        // dx=8 (wx=0) is unobserved chunk (0, 0) -> fallback.
        assert_eq!(partial[8], fallback.column);

        // If fallback fails on a partially-observed tile, return empty so Lod retries.
        fallback.state.lock().unwrap().fail_grid = true;
        assert!(sampler.grid(-16, 0, 2, 16).is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overlay_request_detail_emits_only_local_chunks_and_forwards_missing() {
        let dir = scratch("server-terrain-overlay-detail");
        let local_cols = columns();
        let terrain = ServerTerrain::new(dir.clone());
        terrain.store((0, 0), &local_cols).unwrap();

        let fallback = FakeRemote::new(77, 64, Some(8), 2);
        let fallback_detail = ((2, 0), different_columns());
        fallback
            .state
            .lock()
            .unwrap()
            .details
            .push(fallback_detail.clone());

        let mut sampler = terrain.overlay(fallback.clone()).sampler();
        sampler.request_detail(&[(0, 0), (1, 0)], [0, 0]);

        // Only (1, 0) is forwarded; (0, 0) is answered locally without emitting
        // empty defaults for (1, 0).
        assert_eq!(
            fallback.state.lock().unwrap().detail_requests,
            vec![vec![(1, 0)]]
        );
        let drained = sampler.drain_details();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0], ((0, 0), local_cols));
        assert_eq!(drained[1], fallback_detail);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overlay_observed_edits_propagate_and_metadata_delegates() {
        let dir = scratch("server-terrain-overlay-observed");
        let original = columns();
        let edited = different_columns();
        let terrain = ServerTerrain::new(dir.clone());
        terrain.store((2, 3), &original).unwrap();

        let fallback = FakeRemote::new(55, 70, Some(12), 1);
        let overlay = terrain.clone().overlay(fallback.clone());
        assert!(overlay.keeps_observed());
        assert_eq!(overlay.waiting_samplers(), Some(12));

        let mut sampler = overlay.clone().sampler();
        assert!(sampler.fork().is_some());
        assert!(sampler.fork().is_none(), "must honor fallback fork cap");
        sampler.set_approximate(true);
        assert_eq!(fallback.state.lock().unwrap().approximate, vec![true]);

        // Initial read serves original local chunk.
        assert_eq!(sampler.sample(2 * 16 + 1, 3 * 16), original[1].surface);

        // Observing an edit updates local storage and overrides immediately.
        sampler.observed((2, 3), &edited);
        assert_eq!(fallback.state.lock().unwrap().observed, vec![(2, 3)]);
        assert_eq!(sampler.sample(2 * 16 + 1, 3 * 16), edited[1].surface);
        assert_eq!(sampler.grid(2 * 16, 3 * 16, 1, 16), edited.to_vec());

        // Also persists to disk.
        drop(sampler);
        drop(overlay);
        drop(terrain);
        let reopened = ServerTerrain::new(dir.clone());
        assert_eq!(reopened.chunk(2, 3), Some(edited));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overlay_coarse_grid_uses_majority_threshold_and_falls_back_otherwise() {
        let dir = scratch("server-terrain-overlay-coarse");
        let local_cols = columns();
        let terrain = ServerTerrain::new(dir.clone());
        // Cell (0, 0) at stride=32 covers 2x2 chunks: (0,0), (1,0), (0,1), (1,1).
        // Store 1 chunk there (1*2 < 4) -> fallback.
        terrain.store((0, 0), &local_cols).unwrap();
        // Cell (1, 0) at stride=32 covers (2,0), (3,0), (2,1), (3,1).
        // Store 2 chunks there (2*2 >= 4) -> local reduced.
        terrain.store((2, 0), &local_cols).unwrap();
        terrain.store((3, 0), &local_cols).unwrap();

        let fallback = FakeRemote::new(42, 60, Some(8), 0);
        let mut sampler = terrain.overlay(fallback.clone()).sampler();

        let grid = sampler.grid(0, 0, 32, 2);
        assert_eq!(grid.len(), 4);
        assert_eq!(grid[0], fallback.column);
        assert_eq!(grid[1], Column::reduced(&local_cols, 0, 0, 16));
        assert_eq!(grid[2], fallback.column);
        assert_eq!(grid[3], fallback.column);
        assert_eq!(sampler.reduced_column(0, 0, 32), fallback.column);
        assert_eq!(
            sampler.reduced_column(32, 0, 32),
            Column::reduced(&local_cols, 0, 0, 16)
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn overlay_validation_pending_and_invalidation_fall_back_cleanly() {
        let dir = scratch("server-terrain-overlay-validate");
        let cached = columns();
        let different = different_columns();
        let seed = ServerTerrain::new(dir.clone());
        store_four(&seed, &cached);
        drop(seed);

        let fallback = FakeRemote::new(88, 90, Some(8), 0);
        let validating = ServerTerrain::with_bobby_and_validation(dir.clone(), None, true);
        let overlay = validating.overlay(fallback.clone());
        let mut sampler = overlay.clone().sampler();

        // While validation is pending, reads fall back to remote without leaking unvalidated data.
        assert_eq!(sampler.sample(1, 0), fallback.column.surface);
        assert_eq!(
            sampler.grid(0, 0, 1, 16),
            vec![fallback.column.clone(); 256]
        );
        sampler.request_detail(&[(0, 0)], [0, 0]);
        assert!(sampler.drain_details().is_empty());
        assert_eq!(
            fallback.state.lock().unwrap().detail_requests,
            vec![vec![(0, 0)]]
        );

        // Four mismatching overlaps invalidate and delete the cache, while fallback stays intact.
        for x in 0..4 {
            sampler.observed((x, 0), &different);
        }
        assert!(overlay.invalidated());
        assert!(!dir.exists());
        assert_eq!(sampler.sample(1, 0), fallback.column.surface);
        assert_eq!(
            sampler.grid(0, 0, 1, 16),
            vec![fallback.column.clone(); 256]
        );
    }
}
