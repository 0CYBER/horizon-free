//! A snapshot of the world generator's three block tables (`cached-collision.nbt`,
//! `cached-support.nbt`, `block-properties.nbt` under the bundle's `blocks/`), as
//! [`BlockBehavior::load`](super::BlockBehavior::load) resolves them: reading the
//! 21 MB of NBT took 150 to 200 ms of every world's opening, on the path the
//! generator's other tables wait for. The tables depend on those files and the
//! block registry alone (not on the data packs, which only change the tags the
//! survival rules bind afterwards), so the key is this snapshot's format
//! version, the files' contents and every registry state
//! ([`keyed_snapshots::key`]) — no build hash, so loader or layout changes
//! must bump `VERSION`. Any miss or error loads the files.
use crate::{
    block_properties::{BlockDefinitionProperties, BlockPropertiesRegistry, BoundOcclusionFaces},
    block_support::{BlockSupportRegistry, CachedBlockSupportRegistry},
    collision::{CachedCollisionRegistry, share_shapes},
    level::data::keyed_snapshots::{
        self, KeyUse, Shape, SourceStamps, grid_key, shape_from_wire, shape_wire,
    },
    registry::{BlockRegistry, BlockStateId},
};
use horizon_core::geometry::VoxelShape;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAGIC: &[u8; 8] = b"HZWGBLK\0";
const VERSION: u32 = 4;
const FILE_NAME: &str = "worldgen-blocks-v2.bin";
/// The files the tables are read from, under the bundle's `blocks/`.
const SOURCES: [&str; 3] = [
    "cached-collision.nbt",
    "cached-support.nbt",
    "block-properties.nbt",
];

/// What `BlockBehavior::load` reads from the three tables.
pub(super) type Tables = (
    CachedCollisionRegistry<'static>,
    BlockPropertiesRegistry<'static>,
    Arc<BlockSupportRegistry<'static>>,
);

#[derive(Serialize, Deserialize)]
struct Snapshot {
    collision: Collision,
    support: Collision,
    support_states: Vec<Option<[u8; 3]>>,
    /// Each block's definition flags, in name order (`block-properties.nbt`'s bits).
    definitions: Vec<(String, u8)>,
    properties: Vec<u8>,
    occlusion_faces: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Collision {
    shapes: Vec<Entry>,
    state_shapes: Vec<i32>,
    grid_count: u64,
    canonical_identities: bool,
    contexts: Vec<(u32, [Option<u32>; 9])>,
    outline_edges: Vec<(u32, Vec<[f64; 6]>)>,
    scaffolding_collision: Vec<u32>,
    block_entity_shapes: Vec<u32>,
}

/// A table's shape, with the identity `CachedCollisionRegistry::from_table` gave
/// it: identities decide vanilla's shortcuts (`Shapes.block()`, face caches).
#[derive(Serialize, Deserialize)]
enum Entry {
    /// The shared `VoxelShape::empty()` / `VoxelShape::block()`.
    Empty,
    Block,
    /// A new identity over the grid of the earlier entry at this index (a
    /// repeated grid: `fresh_identity`).
    FreshOf(u32),
    New(Shape),
}

/// The resource root over the bundle `dir`, and the tables' files.
fn sources(dir: &Path) -> io::Result<(&Path, Vec<PathBuf>)> {
    let root = dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| io::Error::other("worldgen blocks outside a resource root"))?;
    Ok((root, SOURCES.iter().map(|name| dir.join(name)).collect()))
}

/// The stamps of the tables' sources before the tables are read, for
/// [`store`]. `None` without a cache folder or a resource root.
pub(super) fn stamps_before_load(dir: &Path) -> Option<SourceStamps> {
    keyed_snapshots::dir()?;
    stamps(dir).ok()
}

fn stamps(dir: &Path) -> io::Result<SourceStamps> {
    let (root, files) = sources(dir)?;
    keyed_snapshots::stamps(root, &files)
}

/// The key of the tables' snapshot: an error when the bundle isn't under a
/// resource root with the block sources (a test bundle), or a file is missing.
fn key(dir: &Path, registry: &BlockRegistry, key_use: KeyUse) -> io::Result<[u8; 32]> {
    let (root, files) = sources(dir)?;
    keyed_snapshots::key(
        "horizon worldgen block tables 2",
        VERSION,
        registry,
        root,
        &files,
        key_use,
    )
}

/// The tables from the cache folder's snapshot, if one was made for these
/// files, this registry and this snapshot format version.
pub(super) fn read(dir: &Path, registry: &'static BlockRegistry) -> Option<Tables> {
    read_from(keyed_snapshots::dir()?, dir, registry)
}

fn read_from(cache: &Path, dir: &Path, registry: &'static BlockRegistry) -> Option<Tables> {
    let bytes = keyed_snapshots::read(cache, FILE_NAME, MAGIC, VERSION, || {
        key(dir, registry, KeyUse::Find)
    })?;
    let snapshot: Snapshot = postcard::from_bytes(&bytes).ok()?;
    match snapshot.restore(registry) {
        Ok(tables) => Some(tables),
        Err(e) => {
            log::warn!("Horizon: worldgen block table snapshot unusable, reading the tables: {e}");
            None
        }
    }
}

/// Keep `tables` for the next start, unless a source changed since `before`,
/// taken before they were read. The capture is taken here; the key, the
/// encoding and the write run on a thread of their own, so the load doesn't
/// wait for them.
pub(super) fn store(
    dir: &Path,
    registry: &'static BlockRegistry,
    tables: &Tables,
    before: SourceStamps,
) {
    let Some(cache) = keyed_snapshots::dir() else {
        return;
    };
    let snapshot = Snapshot::capture(tables);
    let dir = dir.to_owned();
    let pending = horizon_core::background_writes::begin();
    let spawned = std::thread::Builder::new()
        .name("Worldgen snapshot".into())
        .spawn(move || {
            let _pending = pending;
            if let Err(e) = write_to(cache, &dir, registry, &snapshot, &before) {
                log::debug!("Horizon: worldgen block table snapshot not written: {e}");
            }
        });
    if let Err(e) = spawned {
        log::debug!("Horizon: worldgen block table snapshot not written: {e}");
    }
}

fn write_to(
    cache: &Path,
    dir: &Path,
    registry: &BlockRegistry,
    snapshot: &Snapshot,
    before: &SourceStamps,
) -> io::Result<()> {
    let key = key(dir, registry, KeyUse::Store)?;
    if stamps(dir)? != *before {
        return Err(io::Error::other("sources changed during load"));
    }
    let serialized = postcard::to_allocvec(snapshot).map_err(io::Error::other)?;
    keyed_snapshots::write(cache, FILE_NAME, MAGIC, VERSION, &key, &serialized)
}

impl Collision {
    fn capture(table: &CachedCollisionRegistry<'_>) -> Self {
        let (empty, block) = (VoxelShape::empty(), VoxelShape::block());
        // The first entry of each grid, canonical ones included, as
        // `from_table` keys them: a later entry with that grid is a fresh
        // identity of it.
        let mut first_of: HashMap<Vec<u8>, u32> = HashMap::new();
        let shapes = table
            .shapes
            .iter()
            .enumerate()
            .map(|(index, shape)| {
                let first = *first_of.entry(grid_key(shape)).or_insert(index as u32);
                if shape.same_identity(&empty) {
                    Entry::Empty
                } else if shape.same_identity(&block) {
                    Entry::Block
                } else if first != index as u32 {
                    Entry::FreshOf(first)
                } else {
                    Entry::New(shape_wire(shape))
                }
            })
            .collect();
        let mut contexts: Vec<_> = table
            .contexts
            .iter()
            .map(|(state, ids)| (state.0, ids.map(|id| id.map(|id| id as u32))))
            .collect();
        contexts.sort_unstable_by_key(|(state, _)| *state);
        let mut outline_edges: Vec<_> = table
            .outline_edges
            .iter()
            .map(|(id, edges)| (*id as u32, edges.clone()))
            .collect();
        outline_edges.sort_unstable_by_key(|(id, _)| *id);
        let mut scaffolding_collision: Vec<u32> = table
            .scaffolding_collision
            .iter()
            .map(|state| state.0)
            .collect();
        scaffolding_collision.sort_unstable();
        let mut block_entity_shapes: Vec<u32> = table
            .block_entity_shapes
            .iter()
            .map(|state| state.0)
            .collect();
        block_entity_shapes.sort_unstable();
        Self {
            shapes,
            state_shapes: table.state_shapes.clone(),
            grid_count: table.grid_count as u64,
            canonical_identities: table.canonical_identities,
            contexts,
            outline_edges,
            scaffolding_collision,
            block_entity_shapes,
        }
    }

    fn restore(
        self,
        registry: &'static BlockRegistry,
    ) -> io::Result<CachedCollisionRegistry<'static>> {
        let invalid =
            |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_owned());
        if self.state_shapes.len() != registry.len()
            || self
                .state_shapes
                .iter()
                .any(|id| *id < -1 || *id >= self.shapes.len() as i32)
        {
            return Err(invalid("cached shape mapping"));
        }
        let mut shapes: Vec<VoxelShape> = Vec::with_capacity(self.shapes.len());
        for entry in self.shapes {
            shapes.push(match entry {
                Entry::Empty => VoxelShape::empty(),
                Entry::Block => VoxelShape::block(),
                Entry::FreshOf(first) => shapes
                    .get(first as usize)
                    .ok_or_else(|| invalid("repeated grid before its first"))?
                    .fresh_identity(),
                Entry::New(wire) => shape_from_wire(wire)?,
            });
        }
        let in_shapes = |id: u32| (id as usize) < shapes.len();
        let mut contexts = HashMap::with_capacity(self.contexts.len());
        for (state, ids) in self.contexts {
            if state as usize >= registry.len() || ids.iter().flatten().any(|id| !in_shapes(*id)) {
                return Err(invalid("context shape outside the table"));
            }
            contexts.insert(BlockStateId(state), ids.map(|id| id.map(|id| id as usize)));
        }
        let mut outline_edges = HashMap::with_capacity(self.outline_edges.len());
        for (id, edges) in self.outline_edges {
            if !in_shapes(id) {
                return Err(invalid("outline edges outside the table"));
            }
            outline_edges.insert(id as usize, edges);
        }
        let mut scaffolding_collision = std::collections::HashSet::new();
        for state in self.scaffolding_collision {
            if state as usize >= registry.len() {
                return Err(invalid("scaffolding_collision state outside registry"));
            }
            scaffolding_collision.insert(BlockStateId(state));
        }
        let mut block_entity_shapes = std::collections::HashSet::new();
        for state in self.block_entity_shapes {
            if state as usize >= registry.len() {
                return Err(invalid("block_entity_shapes state outside registry"));
            }
            block_entity_shapes.insert(BlockStateId(state));
        }
        Ok(CachedCollisionRegistry {
            registry,
            shapes: share_shapes(shapes),
            state_shapes: self.state_shapes,
            grid_count: self.grid_count as usize,
            canonical_identities: self.canonical_identities,
            contexts,
            outline_edges,
            scaffolding_collision,
            block_entity_shapes,
        })
    }
}

fn definition_bits(d: BlockDefinitionProperties) -> u8 {
    u8::from(d.force_solid_on)
        | u8::from(d.force_solid_off) << 1
        | u8::from(d.replaceable) << 2
        | u8::from(d.liquid) << 3
        | u8::from(d.can_occlude) << 4
}

impl Snapshot {
    fn capture((collision, properties, support): &Tables) -> Self {
        Self {
            collision: Collision::capture(collision),
            support: Collision::capture(&support.cached.shapes),
            support_states: support.cached.states.clone(),
            definitions: properties
                .definitions
                .iter()
                .map(|(name, d)| (name.clone(), definition_bits(*d)))
                .collect(),
            properties: properties.states.to_vec(),
            occlusion_faces: properties.occlusion_faces.states.to_vec(),
        }
    }

    fn restore(self, registry: &'static BlockRegistry) -> io::Result<Tables> {
        let invalid =
            |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_owned());
        if self.support_states.len() != registry.len()
            || self.properties.len() != registry.len()
            || self.occlusion_faces.len() != registry.len()
        {
            return Err(invalid("table size differs from the registry"));
        }
        let collision = self.collision.restore(registry)?;
        let support = BlockSupportRegistry::from_cached(CachedBlockSupportRegistry {
            shapes: self.support.restore(registry)?,
            states: self.support_states,
        })?;
        let properties = BlockPropertiesRegistry {
            registry,
            definitions: self
                .definitions
                .into_iter()
                .map(|(name, bits)| {
                    let d = BlockDefinitionProperties {
                        force_solid_on: bits & 1 != 0,
                        force_solid_off: bits & 2 != 0,
                        replaceable: bits & 4 != 0,
                        liquid: bits & 8 != 0,
                        can_occlude: bits & 16 != 0,
                    };
                    (name, d)
                })
                .collect(),
            states: self.properties.into(),
            occlusion_faces: BoundOcclusionFaces {
                states: self.occlusion_faces.into(),
            },
        };
        Ok((collision, properties, Arc::new(support)))
    }
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
