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
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::SystemTime,
};

const MAGIC: &[u8; 8] = b"HZBEHAV\0";
const VERSION: u32 = 7;
const FILE_NAME: &str = "behaviours-v7.bin";
const REGISTRY_MAGIC: &[u8; 8] = b"HZREGIS\0";
const REGISTRY_VERSION: u32 = 2;
const REGISTRY_FILE_NAME: &str = "registry-v2.bin";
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

fn fingerprint(registry: &BlockRegistry, root: &Path) -> io::Result<[u8; 32]> {
    keyed_fingerprint(b"horizon resolved behaviours 2", VERSION, registry, root)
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
) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(label);
    hasher.update(version.to_le_bytes());
    hasher.update(sources_digest(root)?);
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

/// The source files a snapshot is resolved from, as their paths, lengths and
/// modification times: cheap to take (metadata only, no hashing), so a caller
/// that loads its tables from those sources can stamp them first and a
/// background store can skip its write if they changed while it loaded.
pub type SourceStamps = Vec<(PathBuf, u64, Option<SystemTime>)>;
/// Source stamps and the hash of their contents.
type Sources = (SourceStamps, [u8; 32]);
/// Source hashes already computed by this process: the client's tables and
/// the world generator's are loaded from the same folder, and hashing its
/// 70 MB again took a third of a second on a 4-thread laptop. A file whose
/// length or modification time changed is read again.
static SOURCES: Mutex<Vec<Sources>> = Mutex::new(Vec::new());

fn sources_digest(root: &Path) -> io::Result<[u8; 32]> {
    paths_digest(root, &source_paths(root)?)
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

/// `paths` as their lengths and modification times.
fn path_stamps(paths: &[PathBuf]) -> io::Result<SourceStamps> {
    paths
        .iter()
        .map(|path| {
            let meta = fs::metadata(path)?;
            Ok((path.clone(), meta.len(), meta.modified().ok()))
        })
        .collect()
}

/// `paths` as the hash of their names (relative to `root`), lengths and
/// contents. Digests already computed by this process are kept by the files'
/// lengths and modification times in [`SOURCES`]: a file that changed is read
/// again.
fn paths_digest(root: &Path, paths: &[PathBuf]) -> io::Result<[u8; 32]> {
    let stamps = path_stamps(paths)?;
    let known = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, digest)) = known.iter().find(|(s, _)| *s == stamps) {
        return Ok(*digest);
    }
    drop(known);
    let mut hasher = Sha256::new();
    for path in paths {
        hash_file(&mut hasher, root, path)?;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    SOURCES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((stamps, digest));
    Ok(digest)
}

fn hash_str(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

fn hash_file(hasher: &mut Sha256, root: &Path, path: &Path) -> io::Result<()> {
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
    let bytes = fs::read(path)?;
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(hash_contents(&bytes));
    Ok(())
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
                if let Some(support) = crate::dynamic_support::DynamicSupport::from_state(
                    registry.state(state).unwrap(),
                )? {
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
            dynamic,
            occlusion_cache: Default::default(),
            growth: Default::default(),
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
        file.write_all(&bytes)?;
        file.sync_all()?;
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
    pub(crate) use super::{Shape, shape_from_wire, shape_wire};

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
    ) -> io::Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        hash_str(&mut hasher, label);
        hasher.update(version.to_le_bytes());
        hasher.update(fingerprint(registry, root)?);
        hasher.update(paths_digest(root, files)?);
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
    let fingerprint = fingerprint(registry, root).ok()?;
    let expanded = decode_snapshot(&bytes, MAGIC, VERSION, &fingerprint)?;
    let snapshot: Snapshot = postcard::from_bytes(&expanded).ok()?;
    snapshot.restore(registry).ok()
}

pub(super) fn store(registry: &BlockRegistry, root: &Path, behaviours: &Behaviours) {
    if let Some(dir) = DIR.get() {
        let _ = write(dir, registry, root, behaviours);
    }
}

fn write(
    dir: &Path,
    registry: &BlockRegistry,
    root: &Path,
    behaviours: &Behaviours,
) -> io::Result<()> {
    let fingerprint = fingerprint(registry, root)?;
    let snapshot = Snapshot::capture(behaviours);
    let serialized = postcard::to_allocvec(&snapshot).map_err(|e| invalid(e.to_string()))?;
    write_snapshot(dir, FILE_NAME, MAGIC, VERSION, &fingerprint, &serialized)
}

/// `facts.json` is the registry's only source: the key is the registry
/// format version plus that file's digest.
fn registry_fingerprint(root: &Path) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    hasher.update(b"horizon block registry 2");
    hasher.update(REGISTRY_VERSION.to_le_bytes());
    hasher.update(paths_digest(root, &[root.join("facts.json")])?);
    Ok(hasher.finalize().into())
}

/// The registry and each state's `(air, fluid)` facts.json columns.
type RegistryLoad = (BlockRegistry, Vec<(bool, bool)>);

pub(super) fn load_registry(root: &Path) -> Option<RegistryLoad> {
    load_registry_from(DIR.get()?, root)
}

fn load_registry_from(dir: &Path, root: &Path) -> Option<RegistryLoad> {
    let bytes = fs::read(dir.join(REGISTRY_FILE_NAME)).ok()?;
    let fingerprint = registry_fingerprint(root).ok()?;
    let expanded = decode_snapshot(&bytes, REGISTRY_MAGIC, REGISTRY_VERSION, &fingerprint)?;
    let snapshot: registry_snapshot::Snapshot = postcard::from_bytes(&expanded).ok()?;
    registry_snapshot::restore(snapshot).ok()
}

pub(super) fn store_registry(root: &Path, registry: &BlockRegistry, flags: &[(bool, bool)]) {
    if let Some(dir) = DIR.get() {
        let _ = write_registry(dir, root, registry, flags);
    }
}

fn write_registry(
    dir: &Path,
    root: &Path,
    registry: &BlockRegistry,
    flags: &[(bool, bool)],
) -> io::Result<()> {
    if flags.len() != registry.len() {
        return Err(invalid("registry flags do not match its states"));
    }
    let fingerprint = registry_fingerprint(root)?;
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
    pub use super::SourceStamps;
    use super::*;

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
    ) -> io::Result<[u8; 32]> {
        keyed_fingerprint(label.as_bytes(), version, registry, root)
    }

    /// The block sources under `root` as their paths, lengths and
    /// modification times ([`SourceStamps`]): the same files
    /// [`fingerprint`] hashes, without hashing them. Take them before
    /// loading tables from `root`; a store that recomputes them (cheaply,
    /// on its own thread) and finds them changed must not write, or its
    /// key would describe sources other than the ones its facts came from.
    pub fn source_stamps(root: &Path) -> io::Result<SourceStamps> {
        path_stamps(&source_paths(root)?)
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
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static NEXT_FIXTURE: AtomicU32 = AtomicU32::new(0);

    struct FixtureDir(PathBuf);
    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> FixtureDir {
        let source = crate::test_prepared::mandatory_prepared_root("block-behaviours.json");
        let dir = std::env::temp_dir().join(format!(
            "horizon-behaviour-cache-test-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(dir.join("data/minecraft/tags/fluid")).unwrap();
        for file in [
            "facts.json",
            "block-behaviours.json",
            "gameplay-facts.json",
            "block-tags.json",
            "cached-collision.nbt",
        ] {
            fs::copy(source.join(file), dir.join(file)).unwrap();
        }
        for entry in fs::read_dir(source.join("data/minecraft/tags/fluid")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(
                    entry.path(),
                    dir.join("data/minecraft/tags/fluid")
                        .join(entry.file_name()),
                )
                .unwrap();
            }
        }
        copy_tree(
            &source.join("data/minecraft/tags/item"),
            &dir.join("data/minecraft/tags/item"),
        );
        FixtureDir(dir)
    }

    fn synthetic_fixture(prefix: &str) -> FixtureDir {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        ));
        let root = FixtureDir(dir);
        fs::create_dir_all(root.0.join("data/minecraft/tags/fluid")).unwrap();
        for file in [
            "facts.json",
            "block-behaviours.json",
            "gameplay-facts.json",
            "block-tags.json",
            "cached-collision.nbt",
        ] {
            fs::write(root.0.join(file), file).unwrap();
        }
        root
    }

    /// Copy a tag folder tree (nested tag files included) into the fixture.
    fn copy_tree(source: &Path, dest: &Path) {
        if !source.is_dir() {
            return;
        }
        fs::create_dir_all(dest).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &dest.join(entry.file_name()));
            } else {
                fs::copy(entry.path(), dest.join(entry.file_name())).unwrap();
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn resolved_snapshot_roundtrips_all_fields() {
        let root = fixture();
        let registry = super::super::load_registry(&root.0).unwrap();
        let original = super::super::load_uncached(&registry, &root.0).unwrap();
        let captured = Snapshot::capture(&original);
        let restored = captured.restore(&registry).unwrap();
        assert_eq!(
            serde_json::to_value(Snapshot::capture(&original)).unwrap(),
            serde_json::to_value(Snapshot::capture(&restored)).unwrap(),
            "all resolved fields, shape grids and identities should roundtrip",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn resolved_hot_tag_predicates_match_named_queries_on_fresh_and_cached_loads() {
        let root = fixture();
        let registry = super::super::load_registry(&root.0).unwrap();
        let dir = root.0.join("game/.horizon-cache");
        let bindings = [
            ("minecraft:fire", "minecraft:fire"),
            ("minecraft:blocks_lava_fire_spread", "minecraft:stone"),
            ("minecraft:all_hanging_signs", "minecraft:redstone_torch"),
            (
                "minecraft:wall_hanging_signs",
                "minecraft:redstone_wall_torch",
            ),
            ("minecraft:speleothems", "minecraft:pointed_dripstone"),
            ("minecraft:nether_portal_frame", "minecraft:obsidian"),
        ];
        let stone = registry.default_state("minecraft:stone").unwrap();
        for present in [true, false] {
            let mut definitions = serde_json::Map::new();
            let mut define = |name: &str, member: &str| {
                let tag = serde_json::json!({ "values": [member] }).to_string();
                definitions.insert(name.into(), tag.into());
            };
            define("test:arbitrary", "minecraft:stone");
            if present {
                for (tag, member) in bindings {
                    define(tag, member);
                }
            }
            fs::write(
                root.0.join("block-tags.json"),
                serde_json::to_vec(&definitions).unwrap(),
            )
            .unwrap();

            assert!(load_from(&dir, &registry, &root.0).is_none());
            let fresh = super::super::load_uncached(&registry, &root.0).unwrap();
            write(&dir, &registry, &root.0, &fresh).unwrap();
            let cached = load_from(&dir, &registry, &root.0).expect("cache hit");

            for b in [&fresh, &cached] {
                let hot = &b.hot_tags;
                let handles = [
                    hot.fire.as_deref(),
                    hot.lava_fire_spread.as_deref(),
                    hot.all_hanging_signs.as_deref(),
                    hot.wall_hanging_signs.as_deref(),
                    hot.speleothems.as_deref(),
                    hot.nether_portal_frame.as_deref(),
                ];
                let predicate =
                    |state, tag: Option<&BlockSet>| tag.is_some_and(|set| b.in_set(state, set));
                for ((name, member), handle) in bindings.into_iter().zip(handles) {
                    let state = registry.default_state(member).unwrap();
                    for tag in [handle, b.tag(name)] {
                        assert_eq!(tag.is_some(), present, "{name}");
                        assert_eq!(predicate(state, tag), present, "{name} member");
                        assert!(!predicate(b.air(), tag), "{name} nonmember");
                    }
                }
                assert!(predicate(stone, b.tag("test:arbitrary")));
            }
        }
    }

    /// A folder's sources are hashed once while they stay as they are; a
    /// file rewritten at the same length is hashed again.
    #[test]
    fn sources_are_hashed_once_until_a_file_changes() {
        let root = synthetic_fixture("horizon-sources-digest-test");
        let tags = root.0.join("block-tags.json");
        fs::File::options()
            .write(true)
            .open(&tags)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let entries = || {
            SOURCES
                .lock()
                .unwrap()
                .iter()
                .filter(|(stamps, _)| stamps[0].0.starts_with(&root.0))
                .count()
        };
        let first = sources_digest(&root.0).unwrap();
        assert_eq!(sources_digest(&root.0).unwrap(), first);
        assert_eq!(entries(), 1);
        let mut bytes = fs::read(&tags).unwrap();
        bytes[0] ^= 1;
        fs::write(&tags, bytes).unwrap();
        assert_ne!(sources_digest(&root.0).unwrap(), first);
        assert_eq!(entries(), 2);
    }

    /// An item tag file is a resolved source: changing one (here at the same
    /// length) changes the digest, so a tag-only bundle update cannot serve
    /// a stale snapshot.
    #[test]
    fn an_item_tag_change_changes_the_sources_digest() {
        let root = synthetic_fixture("horizon-item-tag-digest-test");
        let axes = root.0.join("data/minecraft/tags/item/axes.json");
        fs::create_dir_all(axes.parent().unwrap()).unwrap();
        fs::write(&axes, r#"{"values":["minecraft:iron_axe"]}"#).unwrap();
        fs::File::options()
            .write(true)
            .open(&axes)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let first = sources_digest(&root.0).unwrap();
        let mut bytes = fs::read(&axes).unwrap();
        bytes[0] ^= 1;
        fs::write(&axes, &bytes).unwrap();
        assert_ne!(sources_digest(&root.0).unwrap(), first);
    }

    #[test]
    #[ignore = "daily"]
    fn cache_invalidates_sources_and_recovers_from_corruption() {
        let root = fixture();
        // The game's cache folder, apart from the resources.
        let dir = root.0.join("game/.horizon-cache");
        let registry = super::super::load_registry(&root.0).unwrap();
        // What `data::load` does once `set_dir` gave it a folder.
        let load_or_build = || {
            load_from(&dir, &registry, &root.0).unwrap_or_else(|| {
                let built = super::super::load_uncached(&registry, &root.0).unwrap();
                write(&dir, &registry, &root.0, &built).unwrap();
                built
            })
        };
        assert!(load_from(&dir, &registry, &root.0).is_none());
        let initial = load_or_build();
        assert!(dir.join(FILE_NAME).is_file());
        assert!(
            !root.0.join(FILE_NAME).exists(),
            "the resource folder stays untouched"
        );
        let hit = load_from(&dir, &registry, &root.0).expect("cache hit");
        assert_eq!(initial.table.state_count(), hit.table.state_count());
        let tags = root.0.join("block-tags.json");
        fs::OpenOptions::new()
            .append(true)
            .open(&tags)
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        assert!(
            load_from(&dir, &registry, &root.0).is_none(),
            "changed resource must invalidate"
        );
        load_or_build();
        assert!(
            load_from(&dir, &registry, &root.0).is_some(),
            "fallback should replace cache"
        );
        let cache_file = dir.join(FILE_NAME);
        let mut bytes = fs::read(&cache_file).unwrap();
        bytes[80] ^= 0x80;
        fs::write(&cache_file, bytes).unwrap();
        assert!(
            load_from(&dir, &registry, &root.0).is_none(),
            "checksum failure must invalidate"
        );
        load_or_build();
        assert!(load_from(&dir, &registry, &root.0).is_some());
        // A snapshot written under another key (another build of the game,
        // other resources) is never trusted.
        let mut other = fs::read(&cache_file).unwrap();
        other[12] ^= 1;
        fs::write(&cache_file, other).unwrap();
        assert!(load_from(&dir, &registry, &root.0).is_none());
    }

    /// The content digest depends on the bytes alone: a small file is its
    /// SHA-256, a bigger one the digest of its 4 MB pieces' digests — the same
    /// on any machine and thread count.
    #[test]
    fn content_hash_pieces_in_order() {
        assert_eq!(
            hash_contents(b"abc"),
            <[u8; 32]>::from(Sha256::digest(b"abc"))
        );
        let bytes = vec![7u8; HASH_PIECE * 2 + 3];
        let mut hasher = Sha256::new();
        for piece in bytes.chunks(HASH_PIECE) {
            hasher.update(Sha256::digest(piece));
        }
        assert_eq!(hash_contents(&bytes), <[u8; 32]>::from(hasher.finalize()));
    }

    /// A snapshot key is the format version plus the resource and registry
    /// digests: an unrelated `Cargo.lock` edit (not a resolved source) leaves
    /// both keys alone, while a changed resource file — or, for the behaviour
    /// key, a different format version — moves them.
    #[test]
    fn snapshot_keys_track_resources_and_version_not_the_lockfile() {
        let root = synthetic_fixture("horizon-snapshot-key-test");
        let registry = BlockRegistry::from_facts_json(
            &br#"{"states":[
                ["minecraft:air",true,false,"Block{minecraft:air}",{"id":"minecraft:air"}],
                ["minecraft:stone",false,false,"Block{minecraft:stone}",{"id":"minecraft:stone"}]
            ],"defaults":{"minecraft:air":0,"minecraft:stone":1}}"#[..],
        )
        .unwrap();
        fs::write(root.0.join("Cargo.lock"), "one\n").unwrap();
        let key = fingerprint(&registry, &root.0).unwrap();
        let registry_key = registry_fingerprint(&root.0).unwrap();

        fs::write(root.0.join("Cargo.lock"), "two, an unrelated edit\n").unwrap();
        assert_eq!(fingerprint(&registry, &root.0).unwrap(), key);
        assert_eq!(registry_fingerprint(&root.0).unwrap(), registry_key);
        assert_ne!(
            keyed_fingerprint(
                b"horizon resolved behaviours 2",
                VERSION + 1,
                &registry,
                &root.0
            )
            .unwrap(),
            key
        );

        fs::OpenOptions::new()
            .append(true)
            .open(root.0.join("block-tags.json"))
            .unwrap()
            .write_all(b"x")
            .unwrap();
        assert_ne!(fingerprint(&registry, &root.0).unwrap(), key);
        fs::OpenOptions::new()
            .append(true)
            .open(root.0.join("facts.json"))
            .unwrap()
            .write_all(b"x")
            .unwrap();
        assert_ne!(registry_fingerprint(&root.0).unwrap(), registry_key);
    }

    /// `facts.json` alone is a registry fixture's whole resource root.
    fn facts_fixture() -> FixtureDir {
        let source = crate::test_prepared::mandatory_prepared_root("facts.json");
        let dir = std::env::temp_dir().join(format!(
            "horizon-registry-cache-test-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::copy(source.join("facts.json"), dir.join("facts.json")).unwrap();
        FixtureDir(dir)
    }

    #[test]
    #[ignore = "daily"]
    fn registry_snapshot_roundtrips_and_recovers_from_corruption() {
        let root = facts_fixture();
        let (registry, flags) = BlockRegistry::from_facts_json_with_flags(
            std::fs::File::open(root.0.join("facts.json")).unwrap(),
        )
        .unwrap();
        // The game's cache folder, apart from the resources.
        let dir = root.0.join("game/.horizon-cache");
        assert!(load_registry_from(&dir, &root.0).is_none());
        write_registry(&dir, &root.0, &registry, &flags).unwrap();
        assert!(
            !root.0.join(REGISTRY_FILE_NAME).exists(),
            "the resource folder stays untouched"
        );
        let (hit, hit_flags) = load_registry_from(&dir, &root.0).expect("cache hit");
        assert_eq!(hit.len(), registry.len());
        assert_eq!(hit_flags, flags);
        let mut names = std::collections::BTreeSet::new();
        for i in 0..registry.len() as u32 {
            let id = BlockStateId(i);
            assert_eq!(hit.state(id), registry.state(id));
            assert_eq!(hit.id(registry.state(id).unwrap()), Some(id));
            names.insert(&registry.state(id).unwrap().name);
        }
        for name in names {
            assert_eq!(hit.default_state(name), registry.default_state(name));
        }
        // A changed source invalidates; the loader rebuilds and replaces it.
        fs::OpenOptions::new()
            .append(true)
            .open(root.0.join("facts.json"))
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        assert!(
            load_registry_from(&dir, &root.0).is_none(),
            "changed resource must invalidate"
        );
        write_registry(&dir, &root.0, &registry, &flags).unwrap();
        assert!(load_registry_from(&dir, &root.0).is_some());
        let cache_file = dir.join(REGISTRY_FILE_NAME);
        let mut bytes = fs::read(&cache_file).unwrap();
        bytes[80] ^= 0x80;
        fs::write(&cache_file, bytes).unwrap();
        assert!(
            load_registry_from(&dir, &root.0).is_none(),
            "checksum failure must invalidate"
        );
        // A snapshot written under another key is never trusted.
        write_registry(&dir, &root.0, &registry, &flags).unwrap();
        let mut other = fs::read(&cache_file).unwrap();
        other[12] ^= 1;
        fs::write(&cache_file, other).unwrap();
        assert!(load_registry_from(&dir, &root.0).is_none());
    }

    /// The collision table the core phase resolved is the one the behaviours
    /// read: sharing it leaves every resolved table identical.
    #[test]
    #[ignore = "daily"]
    fn shared_collision_shapes_build_the_same_behaviours() {
        let root = fixture();
        let registry = super::super::load_registry(&root.0).unwrap();
        let plain = super::super::load(&registry, &root.0).unwrap();
        let file =
            crate::registry::BlockTableFile::open(&root.0.join("cached-collision.nbt"), &registry)
                .unwrap();
        let shapes =
            crate::collision::CachedCollisionRegistry::from_table(file.table("collision").unwrap())
                .unwrap();
        let shared = super::super::load_with_shapes(&registry, &root.0, &shapes).unwrap();
        let captured = |behaviours: &Behaviours| {
            let mut value = serde_json::to_value(Snapshot::capture(behaviours)).unwrap();
            // Item tags are sets, written in HashSet iteration order, which
            // differs between two loads; they are no part of the shape tables.
            value.as_object_mut().unwrap().remove("item_tags");
            value
        };
        let (left, right) = (captured(&plain), captured(&shared));
        fn first_diff(a: &serde_json::Value, b: &serde_json::Value, path: &str) -> Option<String> {
            use serde_json::Value;
            match (a, b) {
                (Value::Object(a), Value::Object(b)) => {
                    for (key, a) in a {
                        match b.get(key) {
                            Some(b) => {
                                if let Some(d) = first_diff(a, b, &format!("{path}.{key}")) {
                                    return Some(d);
                                }
                            }
                            None => return Some(format!("{path}.{key}: only on the left")),
                        }
                    }
                    b.keys()
                        .find(|key| !a.contains_key(*key))
                        .map(|key| format!("{path}.{key}: only on the right"))
                }
                (Value::Array(a), Value::Array(b)) => {
                    if a.len() != b.len() {
                        return Some(format!("{path}: {} against {}", a.len(), b.len()));
                    }
                    a.iter()
                        .zip(b)
                        .enumerate()
                        .find_map(|(i, (a, b))| first_diff(a, b, &format!("{path}[{i}]")))
                }
                _ => (a != b).then(|| {
                    let short =
                        |v: &serde_json::Value| v.to_string().chars().take(120).collect::<String>();
                    format!("{path}: {} against {}", short(a), short(b))
                }),
            }
        }
        if let Some(diff) = first_diff(&left, &right, "") {
            panic!("shared collision changes the tables: {diff}");
        }
    }
}
