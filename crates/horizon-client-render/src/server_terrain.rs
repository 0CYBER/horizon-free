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
    pending: FxHashMap<(i32, i32), Columns>,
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
            && let Err(e) = self.write((x, z), &columns, Some(kept))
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
        let pending = self.validation_pending.load(Ordering::Acquire);
        if self.validate_cache
            && pending
            && let Some(old) = &old
        {
            let Some(matches) = compare_columns(old, columns) else {
                return self.buffer(key, columns);
            };
            let decision = {
                let mut state = self.state.lock().unwrap();
                state.evidence.entry(key).or_insert(matches);
                (
                    state.evidence.len(),
                    state.evidence.values().filter(|matches| !**matches).count(),
                )
            };
            if decision.0 >= VALIDATION_CHUNKS {
                if decision.1 >= MISMATCHING_CHUNKS {
                    self.invalidate_cache();
                    return Ok(());
                }
                self.validation_pending.store(false, Ordering::Release);
                self.validation_accepted.store(true, Ordering::Release);
            }
        }
        if self.validate_cache && self.validation_pending.load(Ordering::Acquire) {
            return self.buffer(key, columns);
        }
        if pending {
            self.flush_pending()?;
        }
        if old.is_some_and(|old| *old == **columns) {
            return Ok(());
        }
        self.write(key, columns, None)
    }

    fn buffer(&self, key: (i32, i32), columns: &Columns) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if !self.invalidated() && self.validation_pending.load(Ordering::Acquire) {
            state.pending.insert(key, columns.clone());
        }
        Ok(())
    }

    fn flush_pending(&self) -> std::io::Result<()> {
        let pending = {
            let mut state = self.state.lock().unwrap();
            if self.invalidated() || self.validation_pending.load(Ordering::Acquire) {
                return Ok(());
            }
            std::mem::take(&mut state.pending)
        };
        for (key, columns) in pending {
            self.write(key, &columns, None)?;
        }
        Ok(())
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
        state.pending.clear();
        self.invalidated.store(true, Ordering::Release);
        drop(state);
        if let Err(error) = std::fs::remove_dir_all(&self.dir)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            self.warn_once(&error);
        }
    }

    /// `kept`: whether the chunk's record was in the folder before; the
    /// columns aren't written over one another thread kept meanwhile.
    fn write(
        &self,
        (x, z): (i32, i32),
        columns: &Columns,
        kept: Option<bool>,
    ) -> std::io::Result<()> {
        let root = NamedTag {
            name: "".into(),
            tag: encode(x, z, columns),
        };
        let record = ChunkRecord::from_nbt(&root, Compression::Zlib, now(), Limits::default())?;
        let mut state = self.state.lock().unwrap();
        if self.invalidated() {
            return Ok(());
        }
        if self.validation_pending.load(Ordering::Acquire) {
            state.pending.insert((x, z), columns.clone());
            return Ok(());
        }
        let key = (x >> 5, z >> 5);
        if let Some(kept) = kept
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
    if state.chunks.len() >= MAX_CHUNKS {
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
}
