//! Version-pinned cached block collision data, without entity-context behavior.
//!
//! Java's no-context BlockState.getCollisionShape uses its cache when present.
//! The overload taking CollisionContext always calls block behavior instead.
//! This module covers the cached branch only; uncached states remain explicit.
use crate::collision_context::EntityContextKind;
use horizon_core::geometry::{Axis, VoxelShape};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, PoisonError, Weak},
};
use {
    crate::{
        DATA_VERSION,
        chunk::BlockSection,
        compression::invalid,
        registry::{BlockRegistry, BlockStateId, BlockTable},
    },
    horizon_core::nbt::Tag,
};

/// `PipeBlock`'s shape for `size` pixels across (`makeShapes`): the core
/// cube, with an arm from the centre out to each joined side (`sides` by
/// `Direction`: down, up, north, south, west, east).
pub fn pipe_shape(size: f64, sides: [bool; 6]) -> io::Result<VoxelShape> {
    use horizon_core::geometry::{Aabb, ShapeOp, Vec3};
    let (lo, hi) = ((8.0 - size / 2.0) / 16.0, (8.0 + size / 2.0) / 16.0);
    let shape = |min: [f64; 3], max: [f64; 3]| {
        VoxelShape::from_box(Aabb::new(
            Vec3::new(min[0], min[1], min[2]),
            Vec3::new(max[0], max[1], max[2]),
        ))
        .map_err(|e| invalid(e.to_string()))
    };
    let mut result = shape([lo; 3], [hi; 3])?;
    let arms = [
        ([lo, 0.0, lo], [hi, 0.5, hi]),
        ([lo, 0.5, lo], [hi, 1.0, hi]),
        ([lo, lo, 0.0], [hi, hi, 0.5]),
        ([lo, lo, 0.5], [hi, hi, 1.0]),
        ([0.0, lo, lo], [0.5, hi, hi]),
        ([0.5, lo, lo], [1.0, hi, hi]),
    ];
    for (joined, (min, max)) in sides.into_iter().zip(arms) {
        if joined {
            result = shape(min, max)?
                .join(&result, ShapeOp::OR)
                .map_err(|e| invalid(e.to_string()))?;
        }
    }
    Ok(result)
}

#[derive(PartialEq, Eq, Hash)]
struct GridKey {
    coords: [Vec<u64>; 3],
    occupied: Vec<u8>,
    cube: bool,
    axes: u8,
    min: [i32; 3],
    max: [i32; 3],
}

/// One copy of each table's shapes for the process. The window, the server's
/// behaviours and world generation each load the collision table (and the
/// block support table, nearly the same shapes), about 2.5 MB apiece.
///
/// A table equal to a live one takes its whole list; one that has nine tenths
/// of its entries in step with a live one (the support table has a few rows of
/// its own) takes those shapes. Either way, entries that were distinct
/// identities stay distinct.
pub(crate) fn share_shapes(mut shapes: Vec<VoxelShape>) -> Arc<[VoxelShape]> {
    static LIVE: Mutex<Vec<Weak<[VoxelShape]>>> = Mutex::new(Vec::new());
    /// How far ahead an entry is looked for, past rows only one table has.
    const AHEAD: usize = 8;
    let (empty, block) = (VoxelShape::empty(), VoxelShape::block());
    let same = |a: &VoxelShape, b: &VoxelShape| {
        a.same_identity(&empty) == b.same_identity(&empty)
            && a.same_identity(&block) == b.same_identity(&block)
            && a.same_grid(b)
    };
    let mut live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    live.retain(|table| table.strong_count() > 0);
    // Reuse comes from one table only: one source hands each identity out once.
    let mut best: Option<(usize, Vec<VoxelShape>)> = None;
    for table in live.iter().filter_map(Weak::upgrade) {
        let mut taken = shapes.clone();
        let (mut next, mut matched) = (0, 0);
        let mut whole = table.len() == shapes.len();
        for (index, shape) in taken.iter_mut().enumerate() {
            let ahead = table.iter().skip(next).take(AHEAD);
            match ahead.enumerate().find(|(_, other)| same(shape, other)) {
                Some((skipped, other)) => {
                    *shape = other.clone();
                    matched += 1;
                    next += skipped + 1;
                    whole &= next == index + 1;
                }
                None => whole = false,
            }
        }
        if whole {
            return table;
        }
        // A table that is mostly its own keeps the storage its entries share.
        if matched * 10 >= shapes.len() * 9 && best.as_ref().is_none_or(|(most, _)| matched > *most)
        {
            best = Some((matched, taken));
        }
    }
    if let Some((_, taken)) = best {
        shapes = taken;
    }
    let shapes: Arc<[VoxelShape]> = shapes.into();
    live.push(Arc::downgrade(&shapes));
    shapes
}

pub struct CachedCollisionRegistry {
    pub(crate) registry: BlockRegistry,
    pub(crate) shapes: Arc<[VoxelShape]>,
    pub(crate) state_shapes: Vec<i32>,
    pub(crate) grid_count: usize,
    pub(crate) canonical_identities: bool,
    pub(crate) contexts: HashMap<BlockStateId, [Option<usize>; 9]>,
    pub(crate) outline_edges: HashMap<usize, Vec<[f64; 6]>>,
    pub(crate) scaffolding_collision: std::collections::HashSet<BlockStateId>,
    /// Declared mod states whose block takes its shapes from its block entity
    /// (`shapes_from_block_entity`).
    pub(crate) block_entity_shapes: std::collections::HashSet<BlockStateId>,
}
impl CachedCollisionRegistry {
    pub fn registry(&self) -> &BlockRegistry {
        &self.registry
    }
    pub fn from_nbt(tag: &Tag, registry: &BlockRegistry) -> io::Result<Self> {
        Self::from_table(BlockTable::check(tag, registry, "collision")?)
    }
    pub fn from_table(table: BlockTable<'_, '_>) -> io::Result<Self> {
        let (tag, registry) = (table.tag(), table.registry());
        if tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION)) {
            return Err(invalid("collision DataVersion mismatch"));
        }
        let Some(Tag::List(entries)) = tag.get("shapes") else {
            return Err(invalid("missing collision shapes"));
        };
        // Each state can add four outline, four collision and one interaction shape.
        if entries.len() > registry.len().saturating_mul(10) {
            return Err(invalid("too many cached collision shapes"));
        }
        let mut shapes = Vec::with_capacity(entries.len());
        let mut canonical_identities = true;
        let mut seen_canonical = [false; 3];
        let mut grids = HashMap::<GridKey, VoxelShape>::new();
        for entry in entries {
            let canonical = match entry.get("canonical") {
                None => {
                    canonical_identities = false;
                    0
                }
                Some(Tag::Byte(value @ 0..=2)) => *value as usize,
                _ => return Err(invalid("invalid canonical collision identity")),
            };
            if canonical != 0 {
                if seen_canonical[canonical] {
                    return Err(invalid("duplicate canonical collision identity"));
                }
                seen_canonical[canonical] = true;
            }
            let mut coords: [Vec<f64>; 3] = std::array::from_fn(|_| Vec::new());
            for (i, axis) in ["x", "y", "z"].into_iter().enumerate() {
                let Some(Tag::LongArray(bits)) = entry.get(axis) else {
                    return Err(invalid("missing collision coordinates"));
                };
                coords[i] = bits.iter().map(|b| f64::from_bits(*b as u64)).collect();
            }
            let Some(Tag::ByteArray(bits)) = entry.get("occupied") else {
                return Err(invalid("missing collision occupancy"));
            };
            if bits.iter().any(|b| *b != 0 && *b != 1) {
                return Err(invalid("invalid collision occupancy"));
            }
            let occupied = bits.iter().map(|b| *b != 0).collect::<Vec<_>>();
            let Some(Tag::Byte(cube_axes)) = entry.get("cube_axes") else {
                return Err(invalid("missing cube-coordinate metadata"));
            };
            if *cube_axes < 0 || *cube_axes > 7 {
                return Err(invalid("invalid cube-coordinate metadata"));
            }
            let coordinate_cubes = [cube_axes & 1 != 0, cube_axes & 2 != 0, cube_axes & 4 != 0];
            let discrete_bounds = |name| -> io::Result<[i32; 3]> {
                let Some(Tag::IntArray(values)) = entry.get(name) else {
                    return Err(invalid("missing collision discrete extrema"));
                };
                values
                    .as_slice()
                    .try_into()
                    .map_err(|_| invalid("invalid collision discrete extrema length"))
            };
            let min = discrete_bounds("discrete_min")?;
            let max = discrete_bounds("discrete_max")?;
            let cube = match entry.get("cube") {
                Some(Tag::Byte(0)) => false,
                Some(Tag::Byte(1)) => true,
                _ => return Err(invalid("invalid collision cube flag")),
            };
            let key = GridKey {
                coords: std::array::from_fn(|i| coords[i].iter().map(|v| v.to_bits()).collect()),
                occupied: bits.clone(),
                cube,
                axes: *cube_axes as u8,
                min,
                max,
            };
            let shape = if let Some(existing) = grids.get(&key) {
                existing.fresh_identity()
            } else {
                match entry.get("cube") {
                    Some(Tag::Byte(0)) => {
                        VoxelShape::from_mixed_grid(coords, &occupied, coordinate_cubes)
                    }
                    Some(Tag::Byte(1)) => {
                        if *cube_axes != 7 {
                            return Err(invalid("cube shape has array-coordinate metadata"));
                        }
                        let sizes = std::array::from_fn(|i| coords[i].len().saturating_sub(1));
                        let shape = VoxelShape::from_cube(sizes, &occupied)
                            .map_err(|e| invalid(e.to_string()))?;
                        for axis in Axis::ALL {
                            if shape
                                .coordinates(axis)
                                .iter()
                                .map(|v| v.to_bits())
                                .ne(coords[axis as usize].iter().map(|v| v.to_bits()))
                            {
                                return Err(invalid("cube collision coordinates differ"));
                            }
                        }
                        Ok(shape)
                    }
                    _ => return Err(invalid("invalid collision cube flag")),
                }
                .map_err(|e| invalid(e.to_string()))?
                .with_discrete_bounds(min, max)
                .map_err(|e| invalid(e.to_string()))?
            };
            let shape = if canonical == 0 {
                shape
            } else {
                let reference = if canonical == 1 {
                    VoxelShape::empty()
                } else {
                    VoxelShape::block()
                };
                let expected_count = usize::from(canonical == 2);
                if cube != reference.is_cube()
                    || coordinate_cubes != reference.cube_coordinate_axes()
                    || occupied != vec![true; expected_count]
                    || min != [0; 3]
                    || max != [expected_count as i32; 3]
                    || Axis::ALL.into_iter().any(|axis| {
                        key.coords[axis as usize]
                            .iter()
                            .copied()
                            .ne(reference.coordinates(axis).iter().map(|v| v.to_bits()))
                    })
                {
                    return Err(invalid(
                        "canonical collision identity has different geometry",
                    ));
                }
                reference
            };
            grids.entry(key).or_insert_with(|| shape.clone());
            shapes.push(shape);
        }
        let Some(Tag::IntArray(state_shapes)) = tag.get("cached_shapes") else {
            return Err(invalid("missing cached shape mapping"));
        };
        if state_shapes.len() != registry.len()
            || state_shapes
                .iter()
                .any(|id| *id < -1 || *id >= shapes.len() as i32)
        {
            return Err(invalid("invalid cached shape mapping"));
        }
        let mut contexts = HashMap::new();
        let mut outline_edges = HashMap::new();
        if let Some(rows) = tag.get("context_shapes") {
            let Tag::List(rows) = rows else {
                return Err(invalid("context shapes is not a list"));
            };
            if rows.len() > registry.len() {
                return Err(invalid("too many context shape rows"));
            }
            const KEYS: [&str; 9] = [
                "outline_item",
                "outline_player",
                "outline_living",
                "outline_other",
                "collision_item",
                "collision_player",
                "collision_living",
                "collision_other",
                "interaction",
            ];
            for row in rows {
                let Some(Tag::Int(state)) = row.get("state") else {
                    return Err(invalid("context shape missing state"));
                };
                if *state < 0 || *state as usize >= registry.len() {
                    return Err(invalid("context shape state outside registry"));
                }
                let Tag::Compound(fields) = row else {
                    return Err(invalid("context shape row is not a compound"));
                };
                if fields.keys().any(|key| {
                    key.to_string()
                        .map_or(true, |key| key != "state" && !KEYS.contains(&key.as_str()))
                }) {
                    return Err(invalid("unknown context shape field"));
                }
                let mut ids = [None; 9];
                for (i, key) in KEYS.into_iter().enumerate() {
                    let Some(id) = row.get(key) else {
                        continue;
                    };
                    let Tag::Int(id) = id else {
                        return Err(invalid("context shape reference is not an int"));
                    };
                    if *id < 0 || *id as usize >= shapes.len() {
                        return Err(invalid("context shape reference outside shapes"));
                    }
                    ids[i] = Some(*id as usize);
                    if i < 4 {
                        outline_edges
                            .entry(*id as usize)
                            .or_insert_with(|| shapes[*id as usize].edges());
                    }
                }
                if ids.iter().all(Option::is_none)
                    || contexts.insert(BlockStateId(*state as u32), ids).is_some()
                {
                    return Err(invalid("empty or duplicate context shape row"));
                }
            }
        }
        let mut scaffolding_collision = std::collections::HashSet::new();
        if let Some(states) = tag.get("scaffolding_collision") {
            let Tag::IntArray(states) = states else {
                return Err(invalid("scaffolding_collision is not an int array"));
            };
            for &state in states {
                if state < 0 || state as usize >= registry.len() {
                    return Err(invalid("scaffolding_collision state outside registry"));
                }
                scaffolding_collision.insert(BlockStateId(state as u32));
            }
        }
        let mut block_entity_shapes = std::collections::HashSet::new();
        if let Some(states) = tag.get("block_entity_shapes") {
            let Tag::IntArray(states) = states else {
                return Err(invalid("block_entity_shapes is not an int array"));
            };
            for &state in states {
                if state < 0 || state as usize >= registry.len() {
                    return Err(invalid("block_entity_shapes state outside registry"));
                }
                block_entity_shapes.insert(BlockStateId(state as u32));
            }
        }
        Ok(Self {
            registry: registry.clone(),
            shapes: share_shapes(shapes),
            state_shapes: state_shapes.clone(),
            grid_count: grids.len(),
            canonical_identities,
            contexts,
            outline_edges,
            scaffolding_collision,
            block_entity_shapes,
        })
    }
    /// Whether `state` is a declared mod state whose block takes its shapes from its block
    /// entity (`shapes_from_block_entity`).
    pub fn has_block_entity_shapes(&self, state: BlockStateId) -> bool {
        self.block_entity_shapes.contains(&state)
    }
    /// Whether `state` is a declared mod block using scaffolding-style collision.
    pub fn is_scaffolding_collision(&self, state: BlockStateId) -> bool {
        self.scaffolding_collision.contains(&state)
    }
    pub fn has_context_shapes(&self, state: BlockStateId) -> bool {
        self.contexts.contains_key(&state)
    }
    fn context_shape_id(
        &self,
        state: BlockStateId,
        kind: EntityContextKind,
        offset: usize,
    ) -> Option<usize> {
        let kind = kind.index()?;
        self.contexts.get(&state)?[offset + kind]
    }
    /// A declared outline override for an actual entity; no entity uses the ordinary outline.
    pub fn context_outline_shape(
        &self,
        state: BlockStateId,
        kind: EntityContextKind,
    ) -> Option<&VoxelShape> {
        Some(&self.shapes[self.context_shape_id(state, kind, 0)?])
    }
    pub fn context_outline_edges(
        &self,
        state: BlockStateId,
        kind: EntityContextKind,
    ) -> Option<&[[f64; 6]]> {
        Some(
            self.outline_edges
                .get(&self.context_shape_id(state, kind, 0)?)?
                .as_slice(),
        )
    }
    pub fn context_collision_shape(
        &self,
        state: BlockStateId,
        kind: EntityContextKind,
    ) -> Option<&VoxelShape> {
        Some(&self.shapes[self.context_shape_id(state, kind, 4)?])
    }
    pub fn interaction_shape(&self, state: BlockStateId) -> Option<&VoxelShape> {
        Some(&self.shapes[self.contexts.get(&state)?[8]?])
    }
    /// Every declared physical variant participates in conservative cursor metadata.
    pub fn collision_variants(&self, state: BlockStateId) -> impl Iterator<Item = &VoxelShape> {
        self.contexts
            .get(&state)
            .into_iter()
            .flat_map(|ids| ids[4..8].iter())
            .filter_map(|id| id.map(|id| &self.shapes[id]))
    }
    /// Older exports omit native canonical identities. Such imports retain their
    /// local alias graph but cannot support identity-dependent world iteration.
    pub fn has_canonical_identities(&self) -> bool {
        self.canonical_identities
    }
    pub fn shape_count(&self) -> usize {
        self.shapes.len()
    }
    pub fn unique_grid_count(&self) -> usize {
        self.grid_count
    }
    pub fn cached_state_count(&self) -> usize {
        self.state_shapes.iter().filter(|id| **id >= 0).count()
    }
    /// None means vanilla must call block behavior for this state. It does not
    /// mean air, an empty shape, or permission to ignore a collision.
    pub fn cached_shape(&self, state: BlockStateId) -> io::Result<Option<&VoxelShape>> {
        let id = *self
            .state_shapes
            .get(state.0 as usize)
            .ok_or_else(|| invalid("collision state outside registry"))?;
        Ok(if id < 0 {
            None
        } else {
            Some(&self.shapes[id as usize])
        })
    }
    pub fn section_shape(
        &self,
        section: &BlockSection,
        index: usize,
    ) -> io::Result<Option<&VoxelShape>> {
        if !section.registry().same_installation(&self.registry) {
            return Err(invalid("section uses a different collision registry"));
        }
        self.cached_shape(section.get(index)?)
    }
}

#[cfg(test)]
mod pipe_tests {
    use super::*;
    use crate::registry::BlockTableFile;
    use horizon_core::geometry::ShapeOp;
    use std::path::PathBuf;

    /// `pipe_shape` at the chorus plant's 10 pixels is vanilla's own shape for
    /// each of its 64 states.
    #[test]
    fn pipe_shapes_match_the_chorus_plant() {
        let root = std::env::var_os("HORIZON_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION)
            });
        if !root.join("cached-collision.nbt").exists() {
            eprintln!("skipping: no resources at {}", root.display());
            return;
        }
        let registry = crate::level::data::load_registry(&root).unwrap();
        let file = BlockTableFile::open(&root.join("cached-collision.nbt"), &registry).unwrap();
        let cached = CachedCollisionRegistry::from_table(file.table("collision").unwrap()).unwrap();
        let mut checked = 0;
        for id in 0..registry.len() as u32 {
            let state = BlockStateId(id);
            let s = registry.state(state).unwrap();
            if s.name != "minecraft:chorus_plant" {
                continue;
            }
            let sides = ["down", "up", "north", "south", "west", "east"]
                .map(|k| s.properties.get(k).map(String::as_str) == Some("true"));
            let ours = pipe_shape(10.0, sides).unwrap();
            let theirs = cached.cached_shape(state).unwrap().unwrap();
            assert!(
                !ours.join_is_not_empty(theirs, ShapeOp::XOR).unwrap(),
                "{sides:?}"
            );
            assert_eq!(ours.boxes(), theirs.boxes(), "{sides:?}");
            checked += 1;
        }
        assert_eq!(checked, 64);
    }
}

#[cfg(test)]
mod share_tests {
    use super::*;
    use horizon_core::geometry::{Aabb, Vec3};

    fn cube(height: f64) -> VoxelShape {
        VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, height, 1.0),
        ))
        .unwrap()
    }

    /// `first`, then twenty rows every table here has.
    fn table(first: &[f64]) -> Arc<[VoxelShape]> {
        let rows = (1..=20).map(|row| f64::from(row) / 64.0);
        share_shapes(first.iter().copied().chain(rows).map(cube).collect())
    }

    #[test]
    fn equal_tables_share_shapes_and_keep_identities_apart() {
        let first = table(&[0.5, 0.75, 0.75]);
        assert!(!first[1].same_identity(&first[2]));
        assert!(Arc::ptr_eq(&first, &table(&[0.5, 0.75, 0.75])));
        // A table with a row of its own shares the others in step.
        let other = table(&[0.5, 0.875, 0.75, 0.75]);
        for (mine, theirs) in [(0, 0), (2, 1), (3, 2), (4, 3)] {
            assert!(other[mine].same_identity(&first[theirs]));
        }
        assert_eq!(other[1].bounds().unwrap().max(Axis::Y), 0.875);
    }

    #[test]
    fn several_live_tables_never_give_two_entries_one_identity() {
        let _first = table(&[0.4, 0.6, 0.4]);
        let _second = table(&[0.6, 0.4]);
        let third = table(&[0.4, 0.4]);
        assert!(!third[0].same_identity(&third[1]));
    }
}
