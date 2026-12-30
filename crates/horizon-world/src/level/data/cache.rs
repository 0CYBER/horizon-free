//! Disposable, versioned snapshots of resolved data: the behaviour tables
//! and the block-state registry.
//!
//! The source resources remain authoritative. Failed reads, unsupported
//! versions, corrupt payloads and write failures always use the normal loader.
//! Snapshots live in the game's own cache folder ([`set_dir`]), never in the
//! resource folder: that one is shared by worktrees and copied between installed
//! versions by the launcher. A snapshot's key is its format version plus
//! digests of exactly the resource files and registry it is resolved from —
//! never a build or lockfile hash — so unrelated code or dependency edits keep
//! the snapshots, while changed resources miss. Loader or layout changes must
//! therefore bump the format version (`VERSION`, `REGISTRY_VERSION`, and the
//! caller versions of the `shared`/`keyed` snapshots): no build hash catches
//! them any more, and a forgotten bump would silently reuse a stale snapshot.
use super::*;
use crate::registry::snapshot as registry_snapshot;
use horizon_threads::file_change::{self, FileChange, file_change};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::SystemTime,
};

const MAGIC: &[u8; 8] = b"HZBEHAV\0";
const VERSION: u32 = 9;
const FILE_NAME: &str = "behaviours-v9.bin";
const REGISTRY_MAGIC: &[u8; 8] = b"HZREGIS\0";
const REGISTRY_VERSION: u32 = 3;
const REGISTRY_FILE_NAME: &str = "registry-v3.bin";
const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;
const MAX_DECODED_BYTES: usize = 256 * 1024 * 1024;
static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keep snapshots in `dir` (the client passes `<game folder>/.horizon-cache`).
/// Without it (tests, tools, servers), `Behaviours::load` and `load_registry`
/// always use the source loaders.
pub(in crate::level) fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    tags: HashMap<String, Vec<u64>>,
    facts: Vec<Fact>,
    shapes: Vec<Shape>,
    shape_info: Vec<[u8; 3]>,
    fluid_tags: [u8; 6],
    fluid_definitions: HashMap<String, crate::fluid_definitions::FluidDefinition>,
    blocks: Vec<Block>,
    items: HashMap<String, Item>,
    item_tags: HashMap<String, Vec<String>>,
}

#[derive(Serialize, Deserialize)]
struct Fact {
    flags: u32,
    sturdy: u32,
    weak: u32,
    strong: u32,
    fluid_kind: u8,
    fluid_amount: u8,
    fluid_falling: bool,
    emission: u8,
    dampening: u8,
    hardness: f32,
    push: u8,
    instrument: u8,
    shape: i32,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Shape {
    coords: [Vec<f64>; 3],
    occupied: Vec<bool>,
    cube: bool,
    coordinate_cubes: [bool; 3],
    min: [i32; 3],
    max: [i32; 3],
    /// Preserve the shared singleton identities used by vanilla shape shortcuts.
    singleton: u8,
}

#[derive(Serialize, Deserialize)]
struct SetTypeSnapshot {
    name: String,
    can_open_by_hand: bool,
    can_open_by_wind_charge: bool,
    arrows: bool,
    mobs_only: bool,
    door_open: String,
    door_close: String,
    trapdoor_open: String,
    trapdoor_close: String,
    plate_on: String,
    plate_off: String,
    button_on: String,
    button_off: String,
}

#[derive(Serialize, Deserialize)]
struct SoundsSnapshot {
    volume: f32,
    pitch: f32,
    place: String,
    break_: String,
    fall: String,
}

#[derive(Serialize, Deserialize)]
struct Block {
    chain: Vec<u16>,
    interfaces: u16,
    set_type: Option<SetTypeSnapshot>,
    gate_open: Option<String>,
    gate_close: Option<String>,
    open_sound: Option<String>,
    close_sound: Option<String>,
    ticks_to_stay_pressed: i32,
    max_weight: i32,
    link: Option<u16>,
    link2: Option<u16>,
    support_tag: Option<Vec<u64>>,
    support_tag2: Option<Vec<u64>>,
    feature: Option<String>,
    grow_probability: f64,
    growth_direction: u8,
    growing_plant_head: Option<u16>,
    growing_plant_body: Option<u16>,
    growing_plant_kelp: bool,
    schedule_fluid_ticks: bool,
    declared_waterlogged: bool,
    weather: u8,
    ignite_odds: i32,
    burn_odds: i32,
    sounds: SoundsSnapshot,
    item: String,
    dynamic_shape: bool,
    no_loot: bool,
}

#[derive(Serialize, Deserialize)]
struct Item {
    block: u16,
    wall_block: Option<u16>,
    attachment: Option<u8>,
    kind: u8,
    game_master: bool,
}

/// What a snapshot's key is computed for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyUse {
    /// To find a snapshot: the sources' digests may come from an earlier start
    /// ([`kept_digests`]).
    Find,
    /// To write one: this process must have hashed the sources itself, as a
    /// wrong key would outlive the kept digests.
    Store,
}

fn fingerprint(registry: &BlockRegistry, root: &Path, key_use: KeyUse) -> io::Result<[u8; 32]> {
    keyed_fingerprint(
        b"horizon resolved behaviours 2",
        VERSION,
        registry,
        root,
        key_use,
    )
}

/// A snapshot key over `label`, the snapshot format `version`, the block-table
/// sources ([`sources_digest`]) and `registry`. Nothing about the build — no
/// source, manifest, profile or lockfile hash — so only a format-version bump
/// or a change to the resources or registry moves a key.
fn keyed_fingerprint(
    label: &[u8],
    version: u32,
    registry: &BlockRegistry,
    root: &Path,
    key_use: KeyUse,
) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(label);
    hasher.update(version.to_le_bytes());
    hasher.update(sources_digest(root, key_use)?);
    // The registry argument may be modified independently of facts.json.
    hasher.update((registry.len() as u64).to_le_bytes());
    let mut seen = std::collections::HashSet::new();
    for index in 0..registry.len() {
        let state = registry
            .state(BlockStateId(index as u32))
            .ok_or_else(|| invalid("missing registry state"))?;
        hash_str(&mut hasher, &state.name);
        let mut props: Vec<_> = state.properties.iter().collect();
        props.sort_by_key(|(key, _)| *key);
        hasher.update((props.len() as u32).to_le_bytes());
        for (key, value) in props {
            hash_str(&mut hasher, key);
            hash_str(&mut hasher, value);
        }
        if seen.insert(state.name.as_str()) {
            let default = registry
                .default_state(&state.name)
                .ok_or_else(|| invalid("missing default state"))?;
            hasher.update(default.0.to_le_bytes());
        }
    }
    Ok(hasher.finalize().into())
}

/// The source files a snapshot is resolved from, as their paths, lengths,
/// modification times and, where the file system keeps them, their change
/// times and numbers ([`file_change()`]): cheap to take (metadata only, no hashing), so a caller
/// that loads its tables from those sources can stamp them first and a
/// background store can skip its write if they changed while it loaded.
pub type SourceStamps = Vec<SourceStamp>;
type SourceStamp = (PathBuf, u64, Option<SystemTime>, Option<FileChange>);
/// Source stamps, the hash of their contents, and whether this process computed
/// it (an earlier one did otherwise: [`kept_digests`]).
type Sources = (SourceStamps, [u8; 32], bool);
/// Source hashes this process already knows: the client's tables and
/// the world generator's are loaded from the same folder, and hashing its
/// 70 MB again took a third of a second on a 4-thread laptop. A file whose
/// stamp changed is read again.
static SOURCES: Mutex<Vec<Sources>> = Mutex::new(Vec::new());

fn sources_digest(root: &Path, key_use: KeyUse) -> io::Result<[u8; 32]> {
    paths_digest(root, &source_paths(root)?, key_use)
}

/// The files [`sources_digest`] hashes: the block-table sources under `root`
/// and every fluid tag beside them.
pub(super) fn source_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths: Vec<PathBuf> = [
        "facts.json",
        "block-behaviours.json",
        "gameplay-facts.json",
        "block-tags.json",
        "cached-collision.nbt",
    ]
    .iter()
    .map(|relative| root.join(relative))
    .collect();
    paths.extend(crate::tag_layers::paths(root, "fluid")?);
    // The item tags the loader resolves (nested tag files included), like
    // the fluid ones. A root without them resolves none, so a missing
    // folder contributes no files instead of failing the digest.
    let item_dir = root.join("data/minecraft/tags/item");
    if item_dir.is_dir() {
        let mut items = Vec::new();
        let mut pending = vec![item_dir];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    items.push(path);
                }
            }
        }
        items.sort();
        paths.extend(items);
    }
    Ok(paths)
}

/// `paths` as [`SourceStamps`].
fn path_stamps(paths: &[PathBuf]) -> io::Result<SourceStamps> {
    paths
        .iter()
        .map(|path| stamp(path, &file_change::open(path)?))
        .collect()
}

/// The stamp of `file`, opened from `path`.
fn stamp(path: &Path, file: &fs::File) -> io::Result<SourceStamp> {
    let meta = file.metadata()?;
    Ok((
        path.to_owned(),
        meta.len(),
        meta.modified().ok(),
        file_change(file),
    ))
}

/// `paths` as the hash of their names (relative to `root`), lengths and
/// contents. Digests already computed are kept by the files'
/// [`SourceStamps`], by this process in [`SOURCES`] and by earlier ones in
/// the cache folder ([`kept_digests`], only for [`KeyUse::Find`]): a file that
/// changed is read again. A digest is only kept under the stamps of the very
/// files it was read from, and is an error for [`KeyUse::Store`] otherwise:
/// a folder link may lead elsewhere while they are opened.
fn paths_digest(root: &Path, paths: &[PathBuf], key_use: KeyUse) -> io::Result<[u8; 32]> {
    paths_digest_in(DIR.get().map(PathBuf::as_path), root, paths, key_use)
}

fn paths_digest_in(
    cache: Option<&Path>,
    root: &Path,
    paths: &[PathBuf],
    key_use: KeyUse,
) -> io::Result<[u8; 32]> {
    let started = now();
    let stamps = path_stamps(paths)?;
    let known = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, digest, _)) = known
        .iter()
        .find(|(s, _, hashed_here)| *s == stamps && (*hashed_here || key_use == KeyUse::Find))
    {
        return Ok(*digest);
    }
    drop(known);
    let kept = cache.and_then(|dir| Some((dir, kept_digests::sources(root, &stamps)?)));
    let found = match key_use {
        KeyUse::Find => kept
            .as_ref()
            .and_then(|(dir, sources)| kept_digests::get(dir, sources)),
        KeyUse::Store => None,
    };
    let digest = match found {
        Some(digest) => digest,
        None => {
            let mut hasher = Sha256::new();
            let mut as_stamped = true;
            for (path, stamp) in paths.iter().zip(&stamps) {
                as_stamped &= hash_file(&mut hasher, root, path)? == *stamp;
            }
            let digest = hasher.finalize().into();
            if !as_stamped {
                return match key_use {
                    KeyUse::Find => Ok(digest),
                    KeyUse::Store => Err(invalid("sources changed while they were hashed")),
                };
            }
            if let Some((dir, sources)) = kept
                && kept_digests::settled(&stamps, started)
            {
                let _ = kept_digests::put(dir, sources, digest);
            }
            digest
        }
    };
    let mut known = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if found.is_none() {
        known.retain(|(s, _, hashed_here)| *hashed_here || *s != stamps);
    }
    known.push((stamps, digest, found.is_none()));
    Ok(digest)
}

#[cfg(not(test))]
fn now() -> SystemTime {
    SystemTime::now()
}
#[cfg(not(test))]
fn open_source(path: &Path) -> io::Result<fs::File> {
    fs::File::open(path)
}
#[cfg(test)]
use tests::{now, open_source};

/// [`paths_digest`]'s answers from earlier starts, in the cache folder. Every
/// start used to read and hash the 85 MB of block sources again only to learn
/// that its snapshots still fit them.
///
/// Files are told apart by their change times: a file replaced by one of the
/// same length with the same modification time, as a restored copy is, has
/// another. Where the file system keeps none, nothing is kept. A missing, corrupt or unwritable file
/// only means hashing.
mod kept_digests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    const MAGIC: &[u8; 8] = b"HZDIGES\0";
    const VERSION: u32 = 1;
    pub(super) const FILE_NAME: &str = "source-digests-v1.bin";
    /// The newest answers kept: a resource root has three.
    const KEPT: usize = 12;
    /// How long before it was hashed a file must have been changed last. One
    /// written again within its times' step would keep the stamp it was hashed
    /// under.
    const SETTLED: Duration = Duration::from_secs(4);
    static FILE: Mutex<()> = Mutex::new(());

    /// Files as they are looked up in a later process: the root their names
    /// are hashed relative to, then each path, length, modification time since
    /// 1970, file number and change time, all paths absolute.
    #[derive(PartialEq, Serialize, Deserialize)]
    pub(super) struct Sources {
        root: String,
        files: Vec<(String, u64, Duration, u64, i64)>,
    }

    /// `None` when a path is not Unicode or a file has no usable times.
    pub(super) fn sources(root: &Path, stamps: &SourceStamps) -> Option<Sources> {
        let absolute = |path: &Path| std::path::absolute(path).ok()?.to_str().map(str::to_owned);
        Some(Sources {
            root: absolute(root)?,
            files: stamps
                .iter()
                .map(|(path, len, modified, change)| {
                    let modified = (*modified)?.duration_since(UNIX_EPOCH).ok()?;
                    let change = (*change)?;
                    Some((absolute(path)?, *len, modified, change.id, change.time))
                })
                .collect::<Option<_>>()?,
        })
    }

    /// Whether every file was last changed well before `hashed`.
    pub(super) fn settled(stamps: &SourceStamps, hashed: SystemTime) -> bool {
        let past = |at: SystemTime| hashed.duration_since(at).is_ok_and(|age| age >= SETTLED);
        stamps.iter().all(|(_, _, modified, change)| {
            let changed = change
                .and_then(|change| u64::try_from(change.time).ok())
                .map(|time| UNIX_EPOCH + Duration::from_nanos(time));
            modified.is_some_and(past) && changed.is_some_and(past)
        })
    }

    fn read(dir: &Path) -> Vec<(Sources, [u8; 32])> {
        // One byte more than `decode_snapshot` takes: a longer file is refused
        // without reading the rest of it.
        let read = |file: fs::File| {
            let mut bytes = Vec::new();
            file.take(MAX_FILE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        fs::File::open(dir.join(FILE_NAME))
            .and_then(read)
            .ok()
            .and_then(|bytes| decode_snapshot(&bytes, MAGIC, VERSION, &[0; 32]))
            .and_then(|body| postcard::from_bytes(&body).ok())
            .unwrap_or_default()
    }

    pub(super) fn get(dir: &Path, sources: &Sources) -> Option<[u8; 32]> {
        let _file = FILE.lock().unwrap_or_else(|e| e.into_inner());
        read(dir)
            .into_iter()
            .find_map(|(kept, digest)| (kept == *sources).then_some(digest))
    }

    /// Keeps `digest`, and drops those of roots that are gone: some mod sets
    /// get a new root at every start. Not flushed to the disk, as a start waits
    /// for it: what a power cut leaves of the file is refused. Two processes doing so at once may lose one's answer:
    /// those files are then hashed at one more start.
    pub(super) fn put(dir: &Path, sources: Sources, digest: [u8; 32]) -> io::Result<()> {
        let _file = FILE.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = read(dir);
        // The same files' earlier states can't come back under a new time.
        kept.retain(|(old, _)| {
            if old.root != sources.root {
                return Path::new(&old.root).is_dir();
            }
            let paths = |of: &Sources| of.files.iter().map(|f| f.0.clone()).collect::<Vec<_>>();
            paths(old) != paths(&sources)
        });
        kept.insert(0, (sources, digest));
        kept.truncate(KEPT);
        let body = postcard::to_allocvec(&kept).map_err(|e| invalid(e.to_string()))?;
        let bytes = encode_snapshot(MAGIC, VERSION, &[0; 32], &body)?;
        replace_file(dir, FILE_NAME, &bytes, false)
    }
}

fn hash_str(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

/// The stamp of the file that was read, taken once it was.
fn hash_file(hasher: &mut Sha256, root: &Path, path: &Path) -> io::Result<SourceStamp> {
    let relative = path
        .strip_prefix(root)
        .map_err(|e| invalid(e.to_string()))?;
    hash_str(
        hasher,
        &relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
    );
    let mut file = open_source(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(hash_contents(&bytes));
    stamp(path, &file)
}

/// A content hash's piece: files bigger than this hash piece by piece across
/// the idle cores — one SHA-256 stream over tens of megabytes is the
/// fingerprint's cost.
const HASH_PIECE: usize = 4 << 20;

/// `bytes`' digest: one SHA-256 up to [`HASH_PIECE`]; bigger, the SHA-256 of
/// the per-piece digests in order. The scheme is a function of the bytes
/// alone, so every machine keys the same file to the same fingerprint.
fn hash_contents(bytes: &[u8]) -> [u8; 32] {
    let pieces: Vec<&[u8]> = bytes.chunks(HASH_PIECE).collect();
    if pieces.len() <= 1 {
        return Sha256::digest(bytes).into();
    }
    let workers = pieces
        .len()
        .min(horizon_threads::available_parallelism().map_or(1, |n| n.get()));
    if workers <= 1 {
        let mut hasher = Sha256::new();
        for piece in pieces {
            hasher.update(Sha256::digest(piece));
        }
        return hasher.finalize().into();
    }
    let span = pieces.len().div_ceil(workers);
    std::thread::scope(|scope| {
        // The last span hashes here while the workers run.
        let (rest, last) = pieces.split_at(pieces.len() - span);
        let tasks: Vec<_> = rest
            .chunks(span)
            .map(|run| scope.spawn(move || run.iter().map(Sha256::digest).collect::<Vec<_>>()))
            .collect();
        let last: Vec<_> = last.iter().map(Sha256::digest).collect();
        let mut hasher = Sha256::new();
        for task in tasks {
            for digest in task.join().unwrap() {
                hasher.update(digest);
            }
        }
        for digest in last {
            hasher.update(digest);
        }
        hasher.finalize().into()
    })
}

fn direction(index: u8) -> io::Result<Direction> {
    Direction::ALL
        .get(index as usize)
        .copied()
        .ok_or_else(|| invalid("cached direction out of range"))
}
fn direction_index(direction: Direction) -> u8 {
    Direction::ALL.iter().position(|d| *d == direction).unwrap() as u8
}
fn class(index: u16) -> io::Result<Class> {
    Class::ALL
        .get(index as usize)
        .copied()
        .ok_or_else(|| invalid("cached block class out of range"))
}
fn kind(index: u8) -> io::Result<ItemKind> {
    Ok(match index {
        0 => ItemKind::Block,
        1 => ItemKind::DoubleHigh,
        2 => ItemKind::StandingAndWall,
        3 => ItemKind::Scaffolding,
        4 => ItemKind::PlaceOnWater,
        5 => ItemKind::HangingSign,
        6 => ItemKind::SolidBucket,
        7 => ItemKind::Other,
        _ => return Err(invalid("cached item kind out of range")),
    })
}
fn kind_index(kind: ItemKind) -> u8 {
    match kind {
        ItemKind::Block => 0,
        ItemKind::DoubleHigh => 1,
        ItemKind::StandingAndWall => 2,
        ItemKind::Scaffolding => 3,
        ItemKind::PlaceOnWater => 4,
        ItemKind::HangingSign => 5,
        ItemKind::SolidBucket => 6,
        ItemKind::Other => 7,
    }
}
fn push(index: u8) -> io::Result<PushReaction> {
    Ok(match index {
        0 => PushReaction::PushPull,
        1 => PushReaction::Push,
        2 => PushReaction::Popped,
        3 => PushReaction::Immoveable,
        4 => PushReaction::IgnoreEntity,
        _ => return Err(invalid("cached push reaction out of range")),
    })
}
fn push_index(push: PushReaction) -> u8 {
    match push {
        PushReaction::PushPull => 0,
        PushReaction::Push => 1,
        PushReaction::Popped => 2,
        PushReaction::Immoveable => 3,
        PushReaction::IgnoreEntity => 4,
    }
}

impl From<&SetType> for SetTypeSnapshot {
    fn from(value: &SetType) -> Self {
        Self {
            name: value.name.to_string(),
            can_open_by_hand: value.can_open_by_hand,
            can_open_by_wind_charge: value.can_open_by_wind_charge,
            arrows: value.arrows,
            mobs_only: value.mobs_only,
            door_open: value.door_open.to_string(),
            door_close: value.door_close.to_string(),
            trapdoor_open: value.trapdoor_open.to_string(),
            trapdoor_close: value.trapdoor_close.to_string(),
            plate_on: value.plate_on.to_string(),
            plate_off: value.plate_off.to_string(),
            button_on: value.button_on.to_string(),
            button_off: value.button_off.to_string(),
        }
    }
}
impl From<SetTypeSnapshot> for SetType {
    fn from(value: SetTypeSnapshot) -> Self {
        Self {
            name: value.name.into(),
            can_open_by_hand: value.can_open_by_hand,
            can_open_by_wind_charge: value.can_open_by_wind_charge,
            arrows: value.arrows,
            mobs_only: value.mobs_only,
            door_open: Arc::from(value.door_open),
            door_close: Arc::from(value.door_close),
            trapdoor_open: Arc::from(value.trapdoor_open),
            trapdoor_close: Arc::from(value.trapdoor_close),
            plate_on: Arc::from(value.plate_on),
            plate_off: Arc::from(value.plate_off),
            button_on: Arc::from(value.button_on),
            button_off: Arc::from(value.button_off),
        }
    }
}
impl From<&Sounds> for SoundsSnapshot {
    fn from(value: &Sounds) -> Self {
        Self {
            volume: value.volume,
            pitch: value.pitch,
            place: value.place.to_string(),
            break_: value.break_.to_string(),
            fall: value.fall.to_string(),
        }
    }
}
impl From<SoundsSnapshot> for Sounds {
    fn from(value: SoundsSnapshot) -> Self {
        Self {
            volume: value.volume,
            pitch: value.pitch,
            place: Arc::from(value.place),
            break_: Arc::from(value.break_),
            fall: Arc::from(value.fall),
        }
    }
}

/// A shape as a snapshot keeps it: its grid, bounds and singleton identity.
pub(crate) fn shape_wire(shape: &VoxelShape) -> Shape {
    let sizes = shape.sizes();
    let mut occupied = Vec::with_capacity(sizes.iter().product());
    for x in 0..sizes[0] {
        for y in 0..sizes[1] {
            for z in 0..sizes[2] {
                occupied.push(shape.is_full(x as i32, y as i32, z as i32));
            }
        }
    }
    let (min, max) = shape.discrete_bounds();
    Shape {
        coords: std::array::from_fn(|axis| {
            shape
                .coordinates(
                    [
                        horizon_core::geometry::Axis::X,
                        horizon_core::geometry::Axis::Y,
                        horizon_core::geometry::Axis::Z,
                    ][axis],
                )
                .to_vec()
        }),
        occupied,
        cube: shape.is_cube(),
        coordinate_cubes: shape.cube_coordinate_axes(),
        min,
        max,
        singleton: if shape.same_identity(&VoxelShape::block()) {
            1
        } else if shape.same_identity(&VoxelShape::empty()) {
            2
        } else {
            0
        },
    }
}

/// The shape [`shape_wire`] kept.
pub(crate) fn shape_from_wire(wire: Shape) -> io::Result<VoxelShape> {
    let shape = match wire.singleton {
        1 => VoxelShape::block(),
        2 => VoxelShape::empty(),
        0 => {
            if wire.cube {
                let sizes = std::array::from_fn(|axis| wire.coords[axis].len().saturating_sub(1));
                VoxelShape::from_cube(sizes, &wire.occupied).map_err(|e| invalid(e.to_string()))?
            } else {
                VoxelShape::from_mixed_grid(wire.coords, &wire.occupied, wire.coordinate_cubes)
                    .map_err(|e| invalid(e.to_string()))?
            }
        }
        _ => return Err(invalid("invalid cached shape identity")),
    };
    shape
        .with_discrete_bounds(wire.min, wire.max)
        .map_err(|e| invalid(e.to_string()))
}

impl Snapshot {
    fn capture(behaviours: &Behaviours) -> Self {
        let tags = behaviours
            .all_tags
            .iter()
            .map(|(key, value)| (key.clone(), value.0.clone()))
            .collect();
        let facts = behaviours
            .facts
            .iter()
            .map(|fact| Fact {
                flags: fact.flags,
                sturdy: fact.sturdy,
                weak: fact.weak,
                strong: fact.strong,
                // A mod fluid's kind is rebuilt from its block's name on load.
                fluid_kind: fact.fluid.kind().vanilla_index().unwrap_or(0),
                fluid_amount: fact.fluid.amount(),
                fluid_falling: fact.fluid.falling(),
                emission: fact.emission,
                dampening: fact.dampening,
                hardness: fact.hardness,
                push: push_index(fact.push),
                instrument: fact.instrument,
                shape: fact.shape,
            })
            .collect();
        let shapes = behaviours.shapes.iter().map(shape_wire).collect();
        let shape_info = behaviours
            .shape_info
            .iter()
            .map(|info| [info.full_faces, info.nonempty_faces, info.wall_cover])
            .collect();
        let f = behaviours.fluid_tags;
        let fluid_tags = [
            f.water,
            f.lava,
            f.supports_frogspawn,
            f.supports_lily_pad,
            f.supports_sugar_cane_adjacently,
            f.bubble_column_can_occupy,
        ];
        let blocks = behaviours
            .blocks
            .iter()
            .map(|block| Block {
                chain: block.chain.iter().map(|class| *class as u16).collect(),
                interfaces: block.interfaces,
                set_type: block
                    .set_type
                    .as_ref()
                    .map(|value| SetTypeSnapshot::from(value.as_ref())),
                gate_open: block.gate_open.as_ref().map(|v| v.to_string()),
                gate_close: block.gate_close.as_ref().map(|v| v.to_string()),
                open_sound: block.open_sound.as_ref().map(|v| v.to_string()),
                close_sound: block.close_sound.as_ref().map(|v| v.to_string()),
                ticks_to_stay_pressed: block.ticks_to_stay_pressed,
                max_weight: block.max_weight,
                link: block.link.map(|v| v.0),
                link2: block.link2.map(|v| v.0),
                support_tag: block.support_tag.as_ref().map(|v| v.0.clone()),
                support_tag2: block.support_tag2.as_ref().map(|v| v.0.clone()),
                feature: block.feature.as_ref().map(|v| v.to_string()),
                grow_probability: block.grow_probability,
                growth_direction: direction_index(block.growth_direction),
                growing_plant_head: block.growing_plant_head.map(|v| v.0),
                growing_plant_body: block.growing_plant_body.map(|v| v.0),
                growing_plant_kelp: block.growing_plant_kelp,
                schedule_fluid_ticks: block.schedule_fluid_ticks,
                declared_waterlogged: block.declared_waterlogged,
                weather: block.weather,
                ignite_odds: block.ignite_odds,
                burn_odds: block.burn_odds,
                sounds: SoundsSnapshot::from(block.sounds.as_ref()),
                item: block.item.to_string(),
                dynamic_shape: block.dynamic_shape,
                no_loot: block.no_loot,
            })
            .collect();
        let items = behaviours
            .items
            .iter()
            .map(|(name, item)| {
                (
                    name.clone(),
                    Item {
                        block: item.block.0,
                        wall_block: item.wall_block.map(|v| v.0),
                        attachment: item.attachment.map(direction_index),
                        kind: kind_index(item.kind),
                        game_master: item.game_master,
                    },
                )
            })
            .collect();
        let item_tags = behaviours
            .item_tags
            .iter()
            .map(|(name, members)| {
                (
                    name.clone(),
                    members.iter().cloned().collect::<Vec<String>>(),
                )
            })
            .collect();
        Self {
            tags,
            facts,
            shapes,
            shape_info,
            fluid_tags,
            fluid_definitions: behaviours.fluid_definitions.clone(),
            blocks,
            items,
            item_tags,
        }
    }

    fn restore(self, registry: &BlockRegistry) -> io::Result<Behaviours> {
        let mut table = StateTable::new(registry)?;
        let props = Props::resolve(&mut table);
        let named = Named::resolve(&table)?;
        if self.facts.len() != table.state_count()
            || self.blocks.len() != table.block_count()
            || self.shape_info.len() != self.shapes.len()
        {
            return Err(invalid("cached behaviour table size mismatch"));
        }
        let all_tags: HashMap<String, Arc<BlockSet>> = self
            .tags
            .into_iter()
            .map(|(key, value)| (key, Arc::new(BlockSet(value))))
            .collect();
        let tags = Tags::resolve(&all_tags);
        let hot_tags = HotTags::resolve(&all_tags);
        let shapes = self
            .shapes
            .into_iter()
            .map(shape_from_wire)
            .collect::<io::Result<Vec<_>>>()?;
        let shape_info = self
            .shape_info
            .into_iter()
            .map(|row| ShapeInfo {
                full_faces: row[0],
                nonempty_faces: row[1],
                wall_cover: row[2],
            })
            .collect();
        let facts = self
            .facts
            .into_iter()
            .enumerate()
            .map(|(id, wire)| {
                if wire.shape < -1 || wire.shape >= shapes.len() as i32 {
                    return Err(invalid("cached shape index out of range"));
                }
                let fluid_kind = FluidKind::from_tick_id(wire.fluid_kind.into())
                    .ok_or_else(|| invalid("cached fluid kind out of range"))?;
                let fluid = registry
                    .state(BlockStateId(id as u32))
                    .map(crate::fluid::mod_fluid_of_block)
                    .transpose()?
                    .flatten()
                    .unwrap_or_else(|| {
                        FluidState::new(fluid_kind, wire.fluid_amount, wire.fluid_falling)
                    });
                Ok(StateFacts {
                    flags: wire.flags,
                    sturdy: wire.sturdy,
                    weak: wire.weak,
                    strong: wire.strong,
                    fluid,
                    emission: wire.emission,
                    dampening: wire.dampening,
                    hardness: wire.hardness,
                    push: push(wire.push)?,
                    instrument: wire.instrument,
                    shape: wire.shape,
                })
            })
            .collect::<io::Result<InternedTable<StateFacts>>>()?;
        let resolved_push = facts
            .iter()
            .map(|fact| super::super::piston_reactions::CachedReaction::new(fact.push))
            .collect();
        let f = self.fluid_tags;
        let fluid_tags = FluidTags {
            water: f[0],
            lava: f[1],
            supports_frogspawn: f[2],
            supports_lily_pad: f[3],
            supports_sugar_cane_adjacently: f[4],
            bubble_column_can_occupy: f[5],
        };
        let blocks = self
            .blocks
            .into_iter()
            .map(|wire| {
                let chain = wire
                    .chain
                    .into_iter()
                    .map(class)
                    .collect::<io::Result<Vec<_>>>()?;
                let mut classes = ClassSet::default();
                for class in &chain {
                    classes.insert(*class);
                }
                let class = chain.first().copied().unwrap_or(Class::Block);
                for link in [wire.link, wire.link2].into_iter().flatten() {
                    if link as usize >= table.block_count() {
                        return Err(invalid("cached block link out of range"));
                    }
                }
                Ok(BlockData {
                    class,
                    chain,
                    classes,
                    interfaces: wire.interfaces,
                    set_type: wire.set_type.map(|v| Arc::new(SetType::from(v))),
                    gate_open: wire.gate_open.map(Arc::from),
                    gate_close: wire.gate_close.map(Arc::from),
                    open_sound: wire.open_sound.map(Arc::from),
                    close_sound: wire.close_sound.map(Arc::from),
                    ticks_to_stay_pressed: wire.ticks_to_stay_pressed,
                    max_weight: wire.max_weight,
                    link: wire.link.map(BlockId),
                    link2: wire.link2.map(BlockId),
                    support_tag: wire.support_tag.map(|v| Arc::new(BlockSet(v))),
                    support_tag2: wire.support_tag2.map(|v| Arc::new(BlockSet(v))),
                    feature: wire.feature.map(Arc::from),
                    grow_probability: wire.grow_probability,
                    growth_direction: direction(wire.growth_direction)?,
                    growing_plant_head: wire.growing_plant_head.map(BlockId),
                    growing_plant_body: wire.growing_plant_body.map(BlockId),
                    growing_plant_kelp: wire.growing_plant_kelp,
                    schedule_fluid_ticks: wire.schedule_fluid_ticks,
                    declared_waterlogged: wire.declared_waterlogged,
                    weather: wire.weather,
                    ignite_odds: wire.ignite_odds,
                    burn_odds: wire.burn_odds,
                    sounds: Arc::new(Sounds::from(wire.sounds)),
                    item: Arc::from(wire.item),
                    dynamic_shape: wire.dynamic_shape,
                    no_loot: wire.no_loot,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let items = self
            .items
            .into_iter()
            .map(|(name, wire)| {
                if wire.block as usize >= table.block_count()
                    || wire
                        .wall_block
                        .is_some_and(|id| id as usize >= table.block_count())
                {
                    return Err(invalid("cached item block out of range"));
                }
                Ok((
                    name,
                    ItemBinding {
                        block: BlockId(wire.block),
                        wall_block: wire.wall_block.map(BlockId),
                        attachment: wire.attachment.map(direction).transpose()?,
                        kind: kind(wire.kind)?,
                        game_master: wire.game_master,
                    },
                ))
            })
            .collect::<io::Result<HashMap<_, _>>>()?;
        let liquid_blocks = FluidBlockBindings::new(registry)?;
        let mut dynamic = HashMap::new();
        for (id, fact) in facts.iter().enumerate() {
            if fact.shape < 0 {
                let state = BlockStateId(id as u32);
                if let Some(support) = crate::dynamic_support::DynamicSupport::of(registry, state)?
                {
                    dynamic.insert(state, support);
                }
            }
        }
        let potted_by_content = super::potted_by_content(&blocks, &table);
        Ok(Behaviours {
            table,
            props,
            named,
            tags,
            all_tags,
            hot_tags,
            facts,
            resolved_push,
            shapes,
            shape_info,
            fluid_tags,
            fluid_definitions: self.fluid_definitions,
            blocks,
            items,
            item_tags: self
                .item_tags
                .into_iter()
                .map(|(name, members)| (name, members.into_iter().collect()))
                .collect(),
            potted_by_content,
            liquid_blocks,
            fluid_interactions: Default::default(),
            dynamic,
            occlusion_cache: Default::default(),
            growth: Default::default(),
            quiet_shapes: Default::default(),
            block_maps: Default::default(),
        })
    }
}

/// `bytes`' decompressed payload when it is a `magic`/`version` snapshot made
/// for `fingerprint`; anything else — short, another key, a corrupt body —
/// is no snapshot.
fn decode_snapshot(
    bytes: &[u8],
    magic: &[u8; 8],
    version: u32,
    fingerprint: &[u8; 32],
) -> Option<Vec<u8>> {
    // Validate bounds before decoding untrusted cache contents.
    if bytes.len() < 8 + 4 + 32 + 32 || bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    if &bytes[..8] != magic
        || u32::from_le_bytes(bytes[8..12].try_into().ok()?) != version
        || bytes[12..44] != fingerprint[..]
    {
        return None;
    }
    let body = &bytes[76..];
    if Sha256::digest(body).as_slice() != &bytes[44..76] {
        return None;
    }
    let expanded_len = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    if expanded_len > MAX_DECODED_BYTES {
        return None;
    }
    lz4_flex::decompress_size_prepended(body).ok()
}

fn write_snapshot(
    dir: &Path,
    file_name: &str,
    magic: &[u8; 8],
    version: u32,
    fingerprint: &[u8; 32],
    serialized: &[u8],
) -> io::Result<()> {
    let bytes = encode_snapshot(magic, version, fingerprint, serialized)?;
    replace_file(dir, file_name, &bytes, true)
}

/// What [`decode_snapshot`] reads.
fn encode_snapshot(
    magic: &[u8; 8],
    version: u32,
    fingerprint: &[u8; 32],
    serialized: &[u8],
) -> io::Result<Vec<u8>> {
    let body = lz4_flex::compress_prepend_size(serialized);
    if body.len() + 76 > MAX_FILE_BYTES {
        return Err(invalid("snapshot cache too large"));
    }
    let mut bytes = Vec::with_capacity(76 + body.len());
    bytes.extend_from_slice(magic);
    bytes.extend_from_slice(&version.to_le_bytes());
    bytes.extend_from_slice(fingerprint);
    bytes.extend_from_slice(&Sha256::digest(&body));
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

/// `bytes` as `dir/file_name`, put in place whole; `flush` makes sure they are on
/// the disk before that.
fn replace_file(dir: &Path, file_name: &str, bytes: &[u8], flush: bool) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(file_name);
    let tmp = dir.join(format!(
        "{file_name}.tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        if flush {
            file.sync_all()?;
        }
        fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Snapshots of other tables this crate resolves from the prepared resources
/// (the world generator's block tables, `worldgen::generator_blocks`): the
/// same folder ([`set_dir`]), format and checks as the behaviour snapshot,
/// keyed the same way (format version plus resource and registry digests).
/// Every miss or error is `None` or a skipped write.
pub(crate) mod keyed {
    use super::*;
    pub(crate) use super::{KeyUse, Shape, SourceStamps, shape_from_wire, shape_wire};

    /// What tells two shapes' grids apart (coordinates, cells, bounds), not
    /// their identity.
    pub(crate) fn grid_key(shape: &VoxelShape) -> Vec<u8> {
        let wire = Shape {
            singleton: 0,
            ..shape_wire(shape)
        };
        postcard::to_allocvec(&wire).unwrap_or_default()
    }

    /// The cache folder, if the game set one.
    pub(crate) fn dir() -> Option<&'static Path> {
        DIR.get().map(PathBuf::as_path)
    }

    /// The key of a snapshot resolved from `registry` and the `files` under
    /// `root` (the resource root): `label` (the table and its layout), the
    /// snapshot format `version`, the behaviour key ([`fingerprint`]: the
    /// behaviour format version, the block sources and every registry state),
    /// and the files' contents.
    pub(crate) fn key(
        label: &str,
        version: u32,
        registry: &BlockRegistry,
        root: &Path,
        files: &[PathBuf],
        key_use: KeyUse,
    ) -> io::Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        hash_str(&mut hasher, label);
        hasher.update(version.to_le_bytes());
        hasher.update(fingerprint(registry, root, key_use)?);
        hasher.update(paths_digest(root, files, key_use)?);
        Ok(hasher.finalize().into())
    }

    /// The payload of `dir/file_name` when it is a `magic`/`version`
    /// snapshot made for the key `key` returns, computed only when the file
    /// exists.
    pub(crate) fn read(
        dir: &Path,
        file_name: &str,
        magic: &[u8; 8],
        version: u32,
        key: impl FnOnce() -> io::Result<[u8; 32]>,
    ) -> Option<Vec<u8>> {
        let bytes = fs::read(dir.join(file_name)).ok()?;
        decode_snapshot(&bytes, magic, version, &key().ok()?)
    }

    /// The stamps of what [`key`] hashes, for a check that tables read between
    /// two of them are the ones the key describes.
    pub(crate) fn stamps(root: &Path, files: &[PathBuf]) -> io::Result<SourceStamps> {
        let mut paths = source_paths(root)?;
        paths.extend_from_slice(files);
        path_stamps(&paths)
    }

    /// Replace `dir/file_name`, atomically, with a snapshot of `serialized`.
    pub(crate) fn write(
        dir: &Path,
        file_name: &str,
        magic: &[u8; 8],
        version: u32,
        key: &[u8; 32],
        serialized: &[u8],
    ) -> io::Result<()> {
        write_snapshot(dir, file_name, magic, version, key, serialized)
    }
}

pub(super) fn load(registry: &BlockRegistry, root: &Path) -> Option<Behaviours> {
    load_from(DIR.get()?, registry, root)
}

fn load_from(dir: &Path, registry: &BlockRegistry, root: &Path) -> Option<Behaviours> {
    let bytes = fs::read(dir.join(FILE_NAME)).ok()?;
    let fingerprint = fingerprint(registry, root, KeyUse::Find).ok()?;
    let expanded = decode_snapshot(&bytes, MAGIC, VERSION, &fingerprint)?;
    let snapshot: Snapshot = postcard::from_bytes(&expanded).ok()?;
    snapshot.restore(registry).ok()
}

/// The stamps of the sources of a load about to start, for [`store`], when
/// those its caller has already `read` are still as they were stamped before
/// that. `None` otherwise, and without a cache folder, where nothing is stored.
pub(super) fn stamps_before_load(root: &Path, read: &SourceStamps) -> Option<SourceStamps> {
    DIR.get()?;
    stamps_still_as_read(root, read)
}

fn stamps_still_as_read(root: &Path, read: &SourceStamps) -> Option<SourceStamps> {
    let stamps = path_stamps(&source_paths(root).ok()?).ok()?;
    read.iter()
        .all(|one| stamps.contains(one))
        .then_some(stamps)
}

/// Keep `behaviours`, unless a source changed since `before`, taken before
/// they were loaded.
pub(super) fn store(
    registry: &BlockRegistry,
    root: &Path,
    behaviours: &Behaviours,
    before: &SourceStamps,
) {
    if let Some(dir) = DIR.get() {
        let _ = write(dir, registry, root, behaviours, before);
    }
}

/// Refuses a write whose key, already computed, may be of other sources than
/// the tables, which were read after `before` was taken.
fn unchanged_since(before: &SourceStamps, paths: &[PathBuf]) -> io::Result<()> {
    if path_stamps(paths)? != *before {
        return Err(invalid("sources changed during load"));
    }
    Ok(())
}

fn write(
    dir: &Path,
    registry: &BlockRegistry,
    root: &Path,
    behaviours: &Behaviours,
    before: &SourceStamps,
) -> io::Result<()> {
    let fingerprint = fingerprint(registry, root, KeyUse::Store)?;
    unchanged_since(before, &source_paths(root)?)?;
    let snapshot = Snapshot::capture(behaviours);
    let serialized = postcard::to_allocvec(&snapshot).map_err(|e| invalid(e.to_string()))?;
    write_snapshot(dir, FILE_NAME, MAGIC, VERSION, &fingerprint, &serialized)
}

/// `facts.json` is the registry's only source: the key is the registry
/// format version plus that file's digest.
fn registry_fingerprint(cache: &Path, root: &Path, key_use: KeyUse) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(b"horizon block registry 2");
    hasher.update(REGISTRY_VERSION.to_le_bytes());
    hasher.update(paths_digest_in(
        Some(cache),
        root,
        &[root.join("facts.json")],
        key_use,
    )?);
    Ok(hasher.finalize().into())
}

/// The registry and each state's `(air, fluid)` facts.json columns.
type RegistryLoad = (BlockRegistry, Vec<(bool, bool)>);

pub(super) fn load_registry(root: &Path) -> Option<RegistryLoad> {
    load_registry_from(DIR.get()?, root)
}

fn load_registry_from(dir: &Path, root: &Path) -> Option<RegistryLoad> {
    let bytes = fs::read(dir.join(REGISTRY_FILE_NAME)).ok()?;
    let fingerprint = registry_fingerprint(dir, root, KeyUse::Find).ok()?;
    let expanded = decode_snapshot(&bytes, REGISTRY_MAGIC, REGISTRY_VERSION, &fingerprint)?;
    let snapshot: registry_snapshot::Snapshot = postcard::from_bytes(&expanded).ok()?;
    registry_snapshot::restore(snapshot).ok()
}

/// `facts.json` and, for [`store_registry`], the stamp of the very file read,
/// from before it was: its path may lead to another one by then.
pub(super) fn read_registry_source(root: &Path) -> io::Result<(Vec<u8>, SourceStamps)> {
    let path = root.join("facts.json");
    let mut file = open_source(&path)?;
    let before = vec![stamp(&path, &file)?];
    let mut bytes = Vec::with_capacity(before[0].1 as usize);
    file.read_to_end(&mut bytes)?;
    Ok((bytes, before))
}

/// Keep `registry`, unless `facts.json` isn't the file, or not as it was, that
/// [`read_registry_source`] took `before` of.
pub(super) fn store_registry(
    root: &Path,
    registry: &BlockRegistry,
    flags: &[(bool, bool)],
    before: &SourceStamps,
) {
    if let Some(dir) = DIR.get() {
        let _ = write_registry(dir, root, registry, flags, before);
    }
}

fn write_registry(
    dir: &Path,
    root: &Path,
    registry: &BlockRegistry,
    flags: &[(bool, bool)],
    before: &SourceStamps,
) -> io::Result<()> {
    if flags.len() != registry.len() {
        return Err(invalid("registry flags do not match its states"));
    }
    let fingerprint = registry_fingerprint(dir, root, KeyUse::Store)?;
    unchanged_since(before, &[root.join("facts.json")])?;
    let snapshot = registry_snapshot::capture(registry, flags);
    let serialized = postcard::to_allocvec(&snapshot).map_err(|e| invalid(e.to_string()))?;
    write_snapshot(
        dir,
        REGISTRY_FILE_NAME,
        REGISTRY_MAGIC,
        REGISTRY_VERSION,
        &fingerprint,
        &serialized,
    )
}

/// Snapshots that crates above this one keep of their own tables resolved
/// from the same block sources (`horizon-items`' block facts), in the same
/// folder, with the same format, key and checks as the behaviour snapshot.
/// Every miss, mismatch or error is `None` (or a skipped write): the caller
/// then uses its source loader.
pub mod shared {
    use super::*;
    pub use super::{KeyUse, SourceStamps};

    /// The cache folder ([`super::set_dir`]), if one was set. Without it the
    /// caller uses its source loader and stores nothing.
    pub fn dir() -> Option<&'static Path> {
        DIR.get().map(PathBuf::as_path)
    }

    /// The key of a snapshot resolved from `registry` and the block sources
    /// under `root`: `label` names the table and its layout, and `version` is
    /// the snapshot's format version, which the caller must bump whenever its
    /// loader or layout changes.
    pub fn fingerprint(
        label: &str,
        version: u32,
        registry: &BlockRegistry,
        root: &Path,
        key_use: KeyUse,
    ) -> io::Result<[u8; 32]> {
        keyed_fingerprint(label.as_bytes(), version, registry, root, key_use)
    }

    /// The block sources under `root` as their [`SourceStamps`]: the same files
    /// [`fingerprint`] hashes, without hashing them. Take them before
    /// loading tables from `root`; a store that recomputes them (cheaply,
    /// on its own thread) and finds them changed must not write, or its
    /// key would describe sources other than the ones its facts came from.
    pub fn source_stamps(root: &Path) -> io::Result<SourceStamps> {
        path_stamps(&source_paths(root)?)
    }

    /// The one of [`source_stamps`] a collision table is read from.
    pub fn collision_stamps(root: &Path) -> io::Result<SourceStamps> {
        path_stamps(&[root.join("cached-collision.nbt")])
    }

    /// The decompressed payload of `dir/file_name` when it is a
    /// `magic`/`version` snapshot made for the key `fingerprint` returns.
    /// The key is only computed when the file exists.
    pub fn read(
        dir: &Path,
        file_name: &str,
        magic: &[u8; 8],
        version: u32,
        fingerprint: impl FnOnce() -> io::Result<[u8; 32]>,
    ) -> Option<Vec<u8>> {
        let bytes = fs::read(dir.join(file_name)).ok()?;
        decode_snapshot(&bytes, magic, version, &fingerprint().ok()?)
    }

    /// Replace `dir/file_name`, atomically, with a snapshot of `serialized`.
    pub fn write(
        dir: &Path,
        file_name: &str,
        magic: &[u8; 8],
        version: u32,
        fingerprint: &[u8; 32],
        serialized: &[u8],
    ) -> io::Result<()> {
        write_snapshot(dir, file_name, magic, version, fingerprint, serialized)
    }
}

#[cfg(test)]
#[path = "cache/tests.rs"]
mod tests;
