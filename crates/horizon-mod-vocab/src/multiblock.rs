//! Pure, read-only layered multiblock pattern matching over level block lookups.
//!
//! A [`Pattern`] describes a 3D arrangement of blocks as bottom-to-top layers of
//! character rows, interpreted through a [`Legend`]. Matching never mutates the
//! world, never loads chunks, and performs no heap allocations.
//!
//! A [`CuboidPattern`] finds a hollow cuboid whose size the player chooses, within
//! limits, from one of its frame or face blocks. It also never mutates the world or
//! loads chunks; its search allocates and is bounded by [`CuboidPattern::MAX_SIDE`].

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;

use crate::{
    BlockKey, BlockMetadata, BlockState, Host, HostBlockStates, LevelRef, StructureRotation,
};

/// Predicate for a single cell in a multiblock [`Pattern`].
// no wire: local pattern specification evaluated inside the mod; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CellMatcher {
    /// Matches any readable block at this cell. Still requires the position to be
    /// loaded and readable.
    Any,
    /// Matches any air block (`minecraft:air`, `minecraft:cave_air`, or `minecraft:void_air`).
    Air,
    /// Matches any state of the given block.
    Block(BlockKey),
    /// Matches only the exact block state (block and property values).
    State(BlockState),
    /// Matches any block belonging to the named block tag (with or without a
    /// `minecraft:` namespace or leading `#`).
    Tag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LegendEntry {
    matcher: CellMatcher,
    role: Option<String>,
}

/// Maps pattern characters to [`CellMatcher`] predicates and optional role names.
// no wire: local builder for constructing a Pattern inside the mod; never crosses the host/guest wire.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// exhaustive: fields are private; constructed through Legend::new and builder methods.
pub struct Legend {
    entries: BTreeMap<char, LegendEntry>,
}

impl Legend {
    /// Create an empty legend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind `symbol` to `matcher` with no role. Replaces any previous entry for `symbol`.
    pub fn with(mut self, symbol: char, matcher: CellMatcher) -> Self {
        self.entries.insert(
            symbol,
            LegendEntry {
                matcher,
                role: None,
            },
        );
        self
    }

    /// Bind `symbol` to `matcher` and tag matching cells with `role` (for example,
    /// `"controller"` or `"hatch"`). Replaces any previous entry for `symbol`.
    pub fn with_role(
        mut self,
        symbol: char,
        matcher: CellMatcher,
        role: impl Into<String>,
    ) -> Self {
        self.entries.insert(
            symbol,
            LegendEntry {
                matcher,
                role: Some(role.into()),
            },
        );
        self
    }
}

/// Horizontal orientation and mirroring of a [`Pattern`] about its origin `[0, 0, 0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct PatternPlacement {
    /// Quarter-turn rotation around the Y axis, applied after mirroring.
    pub rotation: StructureRotation,
    /// Whether to mirror across the X axis (`x -> -x`) before rotating.
    pub mirrored: bool,
}

impl Default for PatternPlacement {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl PatternPlacement {
    /// Unrotated, unmirrored placement.
    pub const IDENTITY: Self = Self {
        rotation: StructureRotation::None,
        mirrored: false,
    };

    /// Construct a placement from a rotation and mirror flag.
    pub const fn new(rotation: StructureRotation, mirrored: bool) -> Self {
        Self { rotation, mirrored }
    }

    /// Construct an unmirrored placement with the given rotation.
    pub const fn rotated(rotation: StructureRotation) -> Self {
        Self {
            rotation,
            mirrored: false,
        }
    }

    /// All four unmirrored horizontal rotations.
    pub const fn rotations() -> [Self; 4] {
        [
            Self::rotated(StructureRotation::None),
            Self::rotated(StructureRotation::Clockwise90),
            Self::rotated(StructureRotation::Clockwise180),
            Self::rotated(StructureRotation::Counterclockwise90),
        ]
    }

    /// All eight horizontal placements (four rotations, unmirrored and mirrored).
    pub const fn all() -> [Self; 8] {
        [
            Self::new(StructureRotation::None, false),
            Self::new(StructureRotation::Clockwise90, false),
            Self::new(StructureRotation::Clockwise180, false),
            Self::new(StructureRotation::Counterclockwise90, false),
            Self::new(StructureRotation::None, true),
            Self::new(StructureRotation::Clockwise90, true),
            Self::new(StructureRotation::Clockwise180, true),
            Self::new(StructureRotation::Counterclockwise90, true),
        ]
    }
}

/// Failure returned by [`Pattern::new`] when a pattern definition is malformed.
// no wire: local pattern-construction error returned by Pattern::new; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatternError {
    /// The pattern has no layers, a layer has no rows, or a row has no columns.
    Empty,
    /// A layer has a different number of rows than layer 0.
    UnevenLayer {
        /// Zero-based layer index that disagreed with layer 0.
        layer: usize,
        /// Expected row count (from layer 0).
        expected_rows: usize,
        /// Actual row count in `layer`.
        actual_rows: usize,
    },
    /// A row has a different number of characters than row 0 of layer 0.
    UnevenRow {
        /// Zero-based layer index.
        layer: usize,
        /// Zero-based row index within `layer`.
        row: usize,
        /// Expected column count (from layer 0, row 0).
        expected_cols: usize,
        /// Actual column count in this row.
        actual_cols: usize,
    },
    /// A character in the pattern is not defined in the [`Legend`].
    UnknownSymbol {
        /// The undefined character.
        symbol: char,
        /// Zero-based layer index.
        layer: usize,
        /// Zero-based row index within `layer`.
        row: usize,
        /// Zero-based column index within `row`.
        col: usize,
    },
    /// One or more pattern dimensions exceed `i32::MAX` and cannot be named by an `i32` position.
    TooLarge {
        /// The requested `[width, height, depth]` dimensions.
        size: [usize; 3],
    },
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "multiblock pattern is empty"),
            Self::UnevenLayer {
                layer,
                expected_rows,
                actual_rows,
            } => write!(
                f,
                "multiblock pattern layer {layer} has {actual_rows} rows, expected {expected_rows}"
            ),
            Self::UnevenRow {
                layer,
                row,
                expected_cols,
                actual_cols,
            } => write!(
                f,
                "multiblock pattern layer {layer} row {row} has {actual_cols} columns, expected {expected_cols}"
            ),
            Self::UnknownSymbol {
                symbol,
                layer,
                row,
                col,
            } => write!(
                f,
                "multiblock pattern symbol '{symbol}' at layer {layer} row {row} col {col} is not in legend"
            ),
            Self::TooLarge { size } => {
                write!(f, "multiblock pattern dimensions {size:?} exceed i32::MAX")
            }
        }
    }
}

impl std::error::Error for PatternError {}

/// Read-only block lookup for [`Pattern::matches`].
///
/// Game-facing mods should prefer [`Pattern::matches_level`], which reads directly
/// from a [`LevelRef`] and [`Host`] without an adapter. This trait exists for callers
/// that have no [`Host`], such as unit tests backed by an in-memory block map.
pub trait PatternWorld {
    /// The block state at `pos`, or `None` if the position is unloaded, outside world
    /// bounds, or otherwise unreadable.
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState>;

    /// Whether `state` is air (`minecraft:air`, `minecraft:cave_air`, or `minecraft:void_air`).
    fn is_air(&self, state: BlockState) -> bool;

    /// Whether `block` belongs to the block tag `tag` (without a leading `#`).
    /// Returns `None` if tag tables are unavailable.
    fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PatternCell {
    local: [i32; 3],
    matcher: CellMatcher,
    role: Option<String>,
}

/// A compiled 3D multiblock shape validated from layers of characters.
///
/// Layers run bottom-to-top (`+Y`), rows within a layer run north-to-south (`+Z`),
/// and characters within a row run west-to-east (`+X`). Local coordinate `[0, 0, 0]`
/// is layer 0, row 0, column 0.
// no wire: local compiled pattern evaluated inside the mod; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: fields are private; constructed through Pattern::new.
pub struct Pattern {
    size: [i32; 3],
    cells: Vec<PatternCell>,
}

impl Pattern {
    /// Validate and compile a layered multiblock pattern.
    ///
    /// Every layer must have the same non-zero number of rows, every row must have
    /// the same non-zero number of characters, every character must appear in `legend`,
    /// and every dimension must fit in `i32`.
    pub fn new(layers: &[&[&str]], legend: &Legend) -> Result<Self, PatternError> {
        if layers.is_empty() {
            return Err(PatternError::Empty);
        }
        let expected_rows = layers[0].len();
        if expected_rows == 0 {
            return Err(PatternError::Empty);
        }
        let expected_cols = layers[0][0].chars().count();
        if expected_cols == 0 {
            return Err(PatternError::Empty);
        }

        let size = check_dimensions([expected_cols, layers.len(), expected_rows])?;

        let mut cells = Vec::with_capacity(layers.len() * expected_rows * expected_cols);
        for (layer_idx, layer) in layers.iter().enumerate() {
            if layer.len() != expected_rows {
                return Err(PatternError::UnevenLayer {
                    layer: layer_idx,
                    expected_rows,
                    actual_rows: layer.len(),
                });
            }
            for (row_idx, row) in layer.iter().enumerate() {
                let mut col_count = 0usize;
                for (col_idx, ch) in row.chars().enumerate() {
                    col_count = col_idx + 1;
                    if col_idx >= expected_cols {
                        // Finish counting to report the exact column count.
                        continue;
                    }
                    let Some(entry) = legend.entries.get(&ch) else {
                        return Err(PatternError::UnknownSymbol {
                            symbol: ch,
                            layer: layer_idx,
                            row: row_idx,
                            col: col_idx,
                        });
                    };
                    cells.push(PatternCell {
                        local: [col_idx as i32, layer_idx as i32, row_idx as i32],
                        matcher: entry.matcher.clone(),
                        role: entry.role.clone(),
                    });
                }
                if col_count != expected_cols {
                    return Err(PatternError::UnevenRow {
                        layer: layer_idx,
                        row: row_idx,
                        expected_cols,
                        actual_cols: col_count,
                    });
                }
            }
        }

        Ok(Self { size, cells })
    }

    /// Pattern dimensions as `[width (X), height (Y), depth (Z)]`.
    pub const fn size(&self) -> [i32; 3] {
        self.size
    }

    /// Test whether this pattern matches `world` at `origin` with `placement`.
    ///
    /// Returns `None` on the first mismatch, unreadable cell, or unrepresentable
    /// world coordinate. Never allocates.
    pub fn matches(
        &self,
        world: &dyn PatternWorld,
        origin: [i32; 3],
        placement: PatternPlacement,
    ) -> Option<PatternMatch<'_>> {
        for cell in &self.cells {
            let world_pos = placed_position(origin, placement, cell.local)?;
            let state = world.block_state(world_pos)?;
            if !cell_matches_world(&cell.matcher, state, world) {
                return None;
            }
        }
        Some(PatternMatch {
            pattern: self,
            origin,
            placement,
        })
    }

    /// Test whether this pattern matches `level` through `host` at `origin` with `placement`.
    ///
    /// Reads directly through `LevelRef::block_state`, `Host::block_in_tag`, and
    /// `Host::block_states` without loading chunks or allocating. Returns `None` on the
    /// first mismatch, unloaded/unreadable cell, or unrepresentable world coordinate.
    pub fn matches_level(
        &self,
        level: LevelRef,
        host: &dyn Host,
        origin: [i32; 3],
        placement: PatternPlacement,
    ) -> Option<PatternMatch<'_>> {
        for cell in &self.cells {
            let world_pos = placed_position(origin, placement, cell.local)?;
            let state = level.block_state(host, world_pos)?;
            if !cell_matches_host(&cell.matcher, state, host) {
                return None;
            }
        }
        Some(PatternMatch {
            pattern: self,
            origin,
            placement,
        })
    }
}

/// A verified match of a [`Pattern`] at a world origin and [`PatternPlacement`].
// no wire: borrows a local Pattern for the duration of a match; never crosses the host/guest wire.
#[derive(Clone, Copy, Debug)]
// exhaustive: fields are private; constructed only by Pattern::matches and Pattern::matches_level.
pub struct PatternMatch<'a> {
    pattern: &'a Pattern,
    origin: [i32; 3],
    placement: PatternPlacement,
}

impl<'a> PatternMatch<'a> {
    /// World position that local `[0, 0, 0]` mapped to.
    pub const fn origin(&self) -> [i32; 3] {
        self.origin
    }

    /// Orientation and mirroring that matched.
    pub const fn placement(&self) -> PatternPlacement {
        self.placement
    }

    /// Map a pattern-local `[x, y, z]` coordinate to its world position under this match.
    ///
    /// Returns `None` if mirroring, rotating, or adding `origin` would overflow `i32`.
    pub fn position(&self, local: [i32; 3]) -> Option<[i32; 3]> {
        placed_position(self.origin, self.placement, local)
    }

    /// World positions of every cell assigned `role`, in pattern order (layer, row, col).
    pub fn positions<'b>(&'b self, role: &'b str) -> impl Iterator<Item = [i32; 3]> + 'b {
        self.pattern
            .cells
            .iter()
            .filter(move |cell| cell.role.as_deref() == Some(role))
            .filter_map(|cell| self.position(cell.local))
    }

    /// Number of cells assigned `role` in the matched pattern.
    pub fn count(&self, role: &str) -> usize {
        self.pattern
            .cells
            .iter()
            .filter(|cell| cell.role.as_deref() == Some(role))
            .count()
    }
}

/// Why [`CuboidPattern::new`] refused a size range.
// no wire: local construction error returned by CuboidPattern::new; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CuboidError {
    /// A minimum side is under 3, the smallest side with a frame on both ends and an interior between.
    TooSmall {
        /// Axis index: 0 for x, 1 for y, 2 for z.
        axis: usize,
        /// The refused minimum side.
        side: i32,
    },
    /// A minimum side is larger than the maximum side on the same axis.
    MinAboveMax {
        /// Axis index: 0 for x, 1 for y, 2 for z.
        axis: usize,
        /// The minimum side.
        min: i32,
        /// The maximum side.
        max: i32,
    },
    /// A maximum side is larger than [`CuboidPattern::MAX_SIDE`].
    TooLarge {
        /// Axis index: 0 for x, 1 for y, 2 for z.
        axis: usize,
        /// The refused maximum side.
        side: i32,
    },
}

impl fmt::Display for CuboidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooSmall { axis, side } => write!(
                f,
                "cuboid multiblock minimum side {side} on axis {axis} is under 3"
            ),
            Self::MinAboveMax { axis, min, max } => write!(
                f,
                "cuboid multiblock minimum side {min} on axis {axis} is above its maximum {max}"
            ),
            Self::TooLarge { axis, side } => write!(
                f,
                "cuboid multiblock maximum side {side} on axis {axis} is above {}",
                CuboidPattern::MAX_SIDE
            ),
        }
    }
}

impl std::error::Error for CuboidError {}

/// A hollow cuboid multiblock whose size the player chooses, within limits on each axis.
///
/// Each cell of the cuboid is classified by how many of its six outer planes it lies on:
/// two or more make it part of the frame (edges and corners), exactly one makes it a face
/// cell, and none makes it interior. Unlike [`Pattern`], a search allocates: it remembers
/// the blocks it visited.
// no wire: local cuboid specification evaluated inside the mod; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: fields are private; constructed through CuboidPattern::new.
pub struct CuboidPattern {
    min: [i32; 3],
    max: [i32; 3],
    frame: CellMatcher,
    faces: CellMatcher,
    interior: CellMatcher,
}

impl CuboidPattern {
    /// The largest side accepted on any axis, frame included. It bounds one search: the
    /// bounds it follows stay within `MAX_SIDE` on each axis, and it reads each block in
    /// them and in the layer around them at most twice.
    pub const MAX_SIDE: i32 = 64;

    /// A cuboid between `min` and `max` outer sides (`[x, y, z]`, frame included) whose
    /// edges match `frame`, whose face cells match `faces` and whose inside matches
    /// `interior`.
    pub fn new(
        min: [i32; 3],
        max: [i32; 3],
        frame: CellMatcher,
        faces: CellMatcher,
        interior: CellMatcher,
    ) -> Result<Self, CuboidError> {
        for (axis, (&low, &high)) in min.iter().zip(max.iter()).enumerate() {
            if low < 3 {
                return Err(CuboidError::TooSmall { axis, side: low });
            }
            if high > Self::MAX_SIDE {
                return Err(CuboidError::TooLarge { axis, side: high });
            }
            if low > high {
                return Err(CuboidError::MinAboveMax {
                    axis,
                    min: low,
                    max: high,
                });
            }
        }
        Ok(Self {
            min,
            max,
            frame,
            faces,
            interior,
        })
    }

    /// The smallest outer sides accepted, `[x, y, z]`.
    pub const fn min(&self) -> [i32; 3] {
        self.min
    }

    /// The largest outer sides accepted, `[x, y, z]`.
    pub const fn max(&self) -> [i32; 3] {
        self.max
    }

    /// Find the cuboid that the frame or face block at `origin` belongs to in `world`.
    ///
    /// The search follows the frame and face blocks connected to `origin` and takes their
    /// bounds as the cuboid, then checks every cell inside those bounds. It returns `None`
    /// when `origin` is not a frame or face block of the cuboid, the bounds fall outside the
    /// size limits, a cell doesn't match its part, or a block in the bounds or next to the
    /// frame and faces can't be read. A frame or face block that touches the cuboid from
    /// outside stretches the bounds, so the cuboid isn't found.
    pub fn find(&self, world: &dyn PatternWorld, origin: [i32; 3]) -> Option<CuboidMatch> {
        self.find_with(
            origin,
            |pos| world.block_state(pos),
            |matcher, state| cell_matches_world(matcher, state, world),
        )
    }

    /// Find the cuboid that the frame or face block at `origin` belongs to in `level`.
    ///
    /// Reads through `LevelRef::block_state` and never loads chunks: an unloaded block in
    /// the bounds or next to the frame and faces makes it return `None`. See
    /// [`CuboidPattern::find`] for the rules.
    pub fn find_level(
        &self,
        level: LevelRef,
        host: &dyn Host,
        origin: [i32; 3],
    ) -> Option<CuboidMatch> {
        self.find_with(
            origin,
            |pos| level.block_state(host, pos),
            |matcher, state| cell_matches_host(matcher, state, host),
        )
    }

    fn find_with(
        &self,
        origin: [i32; 3],
        read: impl Fn([i32; 3]) -> Option<BlockState>,
        matches: impl Fn(&CellMatcher, BlockState) -> bool,
    ) -> Option<CuboidMatch> {
        let is_shell =
            |state: BlockState| matches(&self.frame, state) || matches(&self.faces, state);
        let (low, high) = self.shell_bounds(origin, &read, &is_shell)?;
        let size = cuboid_size(low, high);
        if (0..3).any(|axis| size[axis] < self.min[axis] || size[axis] > self.max[axis])
            || outer_planes(origin, low, high) == 0
        {
            return None;
        }
        let mut shell = Vec::new();
        for y in low[1]..=high[1] {
            for z in low[2]..=high[2] {
                for x in low[0]..=high[0] {
                    let pos = [x, y, z];
                    let state = read(pos)?;
                    let planes = outer_planes(pos, low, high);
                    let matcher = match planes {
                        0 => &self.interior,
                        1 => &self.faces,
                        _ => &self.frame,
                    };
                    if !matches(matcher, state) {
                        return None;
                    }
                    if planes > 0 {
                        shell.push((pos, state));
                    }
                }
            }
        }
        Some(CuboidMatch {
            min: low,
            max: high,
            shell,
        })
    }

    /// The bounds of the frame and face blocks connected to `origin` through their faces,
    /// or `None` if `origin` isn't one, a block next to one can't be read, or the bounds grow
    /// past `max` on any axis. Each block is read once.
    fn shell_bounds(
        &self,
        origin: [i32; 3],
        read: &impl Fn([i32; 3]) -> Option<BlockState>,
        is_shell: &impl Fn(BlockState) -> bool,
    ) -> Option<([i32; 3], [i32; 3])> {
        const STEPS: [(usize, i32); 6] = [(0, 1), (0, -1), (1, 1), (1, -1), (2, 1), (2, -1)];
        if !is_shell(read(origin)?) {
            return None;
        }
        let (mut low, mut high) = (origin, origin);
        let mut seen = HashSet::from([origin]);
        let mut queue = VecDeque::from([origin]);
        while let Some(pos) = queue.pop_front() {
            for (axis, step) in STEPS {
                let mut next = pos;
                let Some(coordinate) = pos[axis].checked_add(step) else {
                    continue;
                };
                next[axis] = coordinate;
                if !seen.insert(next) || !is_shell(read(next)?) {
                    continue;
                }
                low[axis] = low[axis].min(coordinate);
                high[axis] = high[axis].max(coordinate);
                if cuboid_size(low, high)[axis] > self.max[axis] {
                    return None;
                }
                queue.push_back(next);
            }
        }
        Some((low, high))
    }
}

/// A hollow cuboid found by [`CuboidPattern::find`] or [`CuboidPattern::find_level`].
// no wire: local search result kept inside the mod; never crosses the host/guest wire.
#[derive(Clone, Debug, PartialEq, Eq)]
// exhaustive: fields are private; constructed only by CuboidPattern::find and CuboidPattern::find_level.
pub struct CuboidMatch {
    min: [i32; 3],
    max: [i32; 3],
    shell: Vec<([i32; 3], BlockState)>,
}

impl CuboidMatch {
    /// The corner with the smallest x, y and z.
    pub const fn min(&self) -> [i32; 3] {
        self.min
    }

    /// The corner with the largest x, y and z.
    pub const fn max(&self) -> [i32; 3] {
        self.max
    }

    /// The outer sides `[x, y, z]`, frame included.
    pub fn size(&self) -> [i32; 3] {
        cuboid_size(self.min, self.max)
    }

    /// Whether `pos` is inside the cuboid, frame included.
    pub fn contains(&self, pos: [i32; 3]) -> bool {
        (0..3).all(|axis| (self.min[axis]..=self.max[axis]).contains(&pos[axis]))
    }

    /// Whether `pos` is on the frame: an edge or a corner.
    pub fn is_frame(&self, pos: [i32; 3]) -> bool {
        self.contains(pos) && outer_planes(pos, self.min, self.max) >= 2
    }

    /// Whether `pos` is a face cell: on the outside, but not on an edge.
    pub fn is_face(&self, pos: [i32; 3]) -> bool {
        self.contains(pos) && outer_planes(pos, self.min, self.max) == 1
    }

    /// Whether `pos` is inside the frame and faces.
    pub fn is_interior(&self, pos: [i32; 3]) -> bool {
        self.contains(pos) && outer_planes(pos, self.min, self.max) == 0
    }

    /// Every frame and face cell with the block state it had when the cuboid was found,
    /// in y, then z, then x order.
    pub fn shell(&self) -> impl Iterator<Item = ([i32; 3], BlockState)> + '_ {
        self.shell.iter().copied()
    }

    /// Frame and face positions whose block, as found, satisfies `matcher` in `world`,
    /// such as the valves on a tank's faces.
    pub fn positions_matching<'a>(
        &'a self,
        world: &'a dyn PatternWorld,
        matcher: &'a CellMatcher,
    ) -> impl Iterator<Item = [i32; 3]> + 'a {
        self.shell
            .iter()
            .filter(move |(_, state)| cell_matches_world(matcher, *state, world))
            .map(|(pos, _)| *pos)
    }

    /// Frame and face positions whose block, as found, satisfies `matcher` through `host`.
    pub fn positions_matching_level<'a>(
        &'a self,
        host: &'a dyn Host,
        matcher: &'a CellMatcher,
    ) -> impl Iterator<Item = [i32; 3]> + 'a {
        self.shell
            .iter()
            .filter(move |(_, state)| cell_matches_host(matcher, *state, host))
            .map(|(pos, _)| *pos)
    }
}

fn cuboid_size(low: [i32; 3], high: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|axis| {
        (i64::from(high[axis]) - i64::from(low[axis]) + 1)
            .try_into()
            .unwrap_or(i32::MAX)
    })
}

fn outer_planes(pos: [i32; 3], low: [i32; 3], high: [i32; 3]) -> usize {
    (0..3)
        .filter(|&axis| pos[axis] == low[axis] || pos[axis] == high[axis])
        .count()
}

fn check_dimensions(size: [usize; 3]) -> Result<[i32; 3], PatternError> {
    let Ok(w) = i32::try_from(size[0]) else {
        return Err(PatternError::TooLarge { size });
    };
    let Ok(h) = i32::try_from(size[1]) else {
        return Err(PatternError::TooLarge { size });
    };
    let Ok(d) = i32::try_from(size[2]) else {
        return Err(PatternError::TooLarge { size });
    };
    Ok([w, h, d])
}

fn placed_delta(placement: PatternPlacement, local: [i32; 3]) -> Option<[i32; 3]> {
    let [x, y, z] = local;
    let mx = if placement.mirrored {
        0i32.checked_sub(x)?
    } else {
        x
    };
    match placement.rotation {
        StructureRotation::None => Some([mx, y, z]),
        StructureRotation::Clockwise90 => Some([0i32.checked_sub(z)?, y, mx]),
        StructureRotation::Clockwise180 => Some([0i32.checked_sub(mx)?, y, 0i32.checked_sub(z)?]),
        StructureRotation::Counterclockwise90 => Some([z, y, 0i32.checked_sub(mx)?]),
    }
}

fn placed_position(
    origin: [i32; 3],
    placement: PatternPlacement,
    local: [i32; 3],
) -> Option<[i32; 3]> {
    let [dx, dy, dz] = placed_delta(placement, local)?;
    Some([
        origin[0].checked_add(dx)?,
        origin[1].checked_add(dy)?,
        origin[2].checked_add(dz)?,
    ])
}

fn normalize_tag(tag: &str) -> &str {
    tag.strip_prefix('#').unwrap_or(tag)
}

fn cell_matches_world(matcher: &CellMatcher, state: BlockState, world: &dyn PatternWorld) -> bool {
    match matcher {
        CellMatcher::Any => true,
        CellMatcher::Air => world.is_air(state),
        CellMatcher::Block(expected) => state.block() == *expected,
        CellMatcher::State(expected) => state == *expected,
        CellMatcher::Tag(tag) => {
            world.block_in_tag(state.block(), normalize_tag(tag)) == Some(true)
        }
    }
}

fn cell_matches_host(matcher: &CellMatcher, state: BlockState, host: &dyn Host) -> bool {
    match matcher {
        CellMatcher::Any => true,
        CellMatcher::Air => is_air_in_host(host, state),
        CellMatcher::Block(expected) => state.block() == *expected,
        CellMatcher::State(expected) => state == *expected,
        CellMatcher::Tag(tag) => host.block_in_tag(state.block(), normalize_tag(tag)) == Some(true),
    }
}

fn is_air_in_host(host: &dyn Host, state: BlockState) -> bool {
    if let Some(in_tag) = host.block_in_tag(state.block(), "minecraft:air") {
        return in_tag;
    }
    matches!(
        host.block_states().name(state.block()),
        Ok("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
    )
}

#[cfg(test)]
#[path = "multiblock/cuboid_tests.rs"]
mod cuboid_tests;

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

    use super::*;
    use crate::{BlockStateRecord, DimensionKey, WorldEpoch};

    fn state(block_id: u32, ordinal: u16) -> BlockState {
        BlockStateRecord::new(BlockKey(block_id), ordinal).into()
    }

    const AIR_BLOCK: BlockKey = BlockKey(0);
    const CASING_BLOCK: BlockKey = BlockKey(1);
    const CONTROLLER_BLOCK: BlockKey = BlockKey(2);
    const HATCH_A_BLOCK: BlockKey = BlockKey(3);
    const HATCH_B_BLOCK: BlockKey = BlockKey(4);
    const GLASS_BLOCK: BlockKey = BlockKey(5);

    struct MapWorld {
        blocks: BTreeMap<[i32; 3], BlockState>,
        tags: HashMap<(BlockKey, String), bool>,
        air_blocks: HashSet<BlockKey>,
    }

    impl MapWorld {
        fn new() -> Self {
            let mut air_blocks = HashSet::new();
            air_blocks.insert(AIR_BLOCK);
            Self {
                blocks: BTreeMap::new(),
                tags: HashMap::new(),
                air_blocks,
            }
        }

        fn set(&mut self, pos: [i32; 3], state: BlockState) -> &mut Self {
            self.blocks.insert(pos, state);
            self
        }

        fn tag(&mut self, block: BlockKey, tag: &str) -> &mut Self {
            self.tags.insert((block, tag.to_owned()), true);
            self
        }
    }

    impl PatternWorld for MapWorld {
        fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
            self.blocks.get(&pos).copied()
        }

        fn is_air(&self, state: BlockState) -> bool {
            self.air_blocks.contains(&state.block())
        }

        fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
            Some(
                self.tags
                    .get(&(block, tag.to_owned()))
                    .copied()
                    .unwrap_or(false),
            )
        }
    }

    #[test]
    fn reads_layers_and_names_roles_by_world_position() {
        let controller_lit = state(CONTROLLER_BLOCK.0, 2);
        let controller_unlit = state(CONTROLLER_BLOCK.0, 0);
        let casing = state(CASING_BLOCK.0, 0);
        let casing_alt = state(CASING_BLOCK.0, 1);
        let hatch_a = state(HATCH_A_BLOCK.0, 0);
        let hatch_b = state(HATCH_B_BLOCK.0, 0);
        let air = state(AIR_BLOCK.0, 0);
        let glass = state(GLASS_BLOCK.0, 0);

        let legend = Legend::new()
            .with('C', CellMatcher::Block(CASING_BLOCK))
            .with_role('K', CellMatcher::State(controller_lit), "controller")
            .with_role('H', CellMatcher::Tag("#demo:hatches".into()), "hatch")
            .with('.', CellMatcher::Air)
            .with('*', CellMatcher::Any);

        // Non-square multi-layer shape: size [3, 2, 2] (X=3, Y=2, Z=2)
        let pattern =
            Pattern::new(&[&["CKH", "C.C"], &["*H*", "CCC"]], &legend).expect("valid pattern");
        assert_eq!(pattern.size(), [3, 2, 2]);

        let origin = [10, 64, -20];
        let mut world = MapWorld::new();
        world
            .tag(HATCH_A_BLOCK, "demo:hatches")
            .tag(HATCH_B_BLOCK, "demo:hatches")
            // Layer 0 (y = 64)
            .set([10, 64, -20], casing)
            .set([11, 64, -20], controller_lit)
            .set([12, 64, -20], hatch_a)
            .set([10, 64, -19], casing_alt) // any state of CASING_BLOCK matches
            .set([11, 64, -19], air)
            .set([12, 64, -19], casing)
            // Layer 1 (y = 65)
            .set([10, 65, -20], glass) // Any matches readable glass
            .set([11, 65, -20], hatch_b)
            .set([12, 65, -20], air) // Any matches readable air
            .set([10, 65, -19], casing)
            .set([11, 65, -19], casing)
            .set([12, 65, -19], casing);

        let matched = pattern
            .matches(&world, origin, PatternPlacement::IDENTITY)
            .expect("pattern should match");
        assert_eq!(matched.origin(), origin);
        assert_eq!(matched.placement(), PatternPlacement::IDENTITY);
        assert_eq!(matched.count("controller"), 1);
        assert_eq!(matched.count("hatch"), 2);
        assert_eq!(matched.count("missing"), 0);
        assert_eq!(
            matched.positions("controller").collect::<Vec<_>>(),
            vec![[11, 64, -20]]
        );
        assert_eq!(
            matched.positions("hatch").collect::<Vec<_>>(),
            vec![[12, 64, -20], [11, 65, -20]]
        );

        // Exact State matcher rejects a different state ordinal of the same block.
        world.set([11, 64, -20], controller_unlit);
        assert!(
            pattern
                .matches(&world, origin, PatternPlacement::IDENTITY)
                .is_none()
        );

        // Restore controller and verify Air rejects non-air.
        world.set([11, 64, -20], controller_lit);
        world.set([11, 64, -19], glass);
        assert!(
            pattern
                .matches(&world, origin, PatternPlacement::IDENTITY)
                .is_none()
        );

        // Restore air and verify Tag rejects a block not in the tag.
        world.set([11, 64, -19], air);
        world.set([12, 64, -20], glass);
        assert!(
            pattern
                .matches(&world, origin, PatternPlacement::IDENTITY)
                .is_none()
        );
    }

    #[test]
    fn refuses_a_cell_the_world_cannot_read() {
        let legend = Legend::new()
            .with('C', CellMatcher::Block(CASING_BLOCK))
            .with('.', CellMatcher::Air)
            .with('*', CellMatcher::Any);
        let pattern = Pattern::new(&[&["C.*", "CCC"]], &legend).expect("valid pattern");

        // Missing air cell must NOT be treated as air.
        let mut world = MapWorld::new();
        world
            .set([0, 0, 0], state(CASING_BLOCK.0, 0))
            // [1, 0, 0] deliberately absent (unloaded / unreadable)
            .set([2, 0, 0], state(GLASS_BLOCK.0, 0))
            .set([0, 0, 1], state(CASING_BLOCK.0, 0))
            .set([1, 0, 1], state(CASING_BLOCK.0, 0))
            .set([2, 0, 1], state(CASING_BLOCK.0, 0));
        assert!(
            pattern
                .matches(&world, [0, 0, 0], PatternPlacement::IDENTITY)
                .is_none()
        );

        // Missing Any cell is also refused.
        world.set([1, 0, 0], state(AIR_BLOCK.0, 0));
        world.blocks.remove(&[2, 0, 0]);
        assert!(
            pattern
                .matches(&world, [0, 0, 0], PatternPlacement::IDENTITY)
                .is_none()
        );
    }

    #[test]
    fn refuses_a_position_an_i32_cannot_name() {
        assert_eq!(
            check_dimensions([i32::MAX as usize + 1, 1, 1]),
            Err(PatternError::TooLarge {
                size: [i32::MAX as usize + 1, 1, 1],
            })
        );

        let legend = Legend::new().with('C', CellMatcher::Block(CASING_BLOCK));
        let pattern = Pattern::new(&[&["CC"]], &legend).expect("valid pattern");
        let mut world = MapWorld::new();
        world.set([i32::MAX, 0, 0], state(CASING_BLOCK.0, 0));
        // Local [1, 0, 0] at origin [i32::MAX, 0, 0] overflows i32::MAX.
        assert!(
            pattern
                .matches(&world, [i32::MAX, 0, 0], PatternPlacement::IDENTITY)
                .is_none()
        );

        // PatternMatch::position refuses a mirrored local i32::MIN instead of wrapping.
        let single = Pattern::new(&[&["C"]], &legend).expect("valid single cell");
        let matched = single
            .matches(
                &world,
                [i32::MAX, 0, 0],
                PatternPlacement::new(StructureRotation::None, true),
            )
            .expect("single cell matches at i32::MAX");
        assert_eq!(matched.position([0, 0, 0]), Some([i32::MAX, 0, 0]));
        assert_eq!(matched.position([i32::MIN, 0, 0]), None);
        assert_eq!(matched.position([-1, 0, 0]), None); // mirrored -(-1) = +1, i32::MAX + 1 overflows
    }

    #[test]
    fn turns_and_mirrors_about_the_origin() {
        let legend = Legend::new()
            .with('C', CellMatcher::Block(CASING_BLOCK))
            .with_role('K', CellMatcher::Block(CONTROLLER_BLOCK), "controller")
            .with_role('H', CellMatcher::Block(HATCH_A_BLOCK), "hatch");

        // Asymmetric [3, 2, 2] shape:
        // Layer 0: [0,0,0]=C, [1,0,0]=C, [2,0,0]=K
        //          [0,0,1]=C, [1,0,1]=C, [2,0,1]=C
        // Layer 1: [0,1,0]=C, [1,1,0]=C, [2,1,0]=C
        //          [0,1,1]=H, [1,1,1]=C, [2,1,1]=C
        let pattern = Pattern::new(&[&["CCK", "CCC"], &["CCC", "HCC"]], &legend)
            .expect("valid asymmetric pattern");

        let origin = [5, 10, -3];
        let placements = PatternPlacement::all();
        assert_eq!(placements.len(), 8);

        let mut seen_controllers_and_hatches = BTreeSet::new();
        for placement in placements {
            let mut world = MapWorld::new();
            for cell in &pattern.cells {
                let pos = placed_position(origin, placement, cell.local).unwrap();
                let block = match cell.matcher {
                    CellMatcher::Block(b) => b,
                    _ => unreachable!(),
                };
                world.set(pos, state(block.0, 0));
            }

            // Only this exact placement matches the asymmetric shape.
            let mut matched_placements = Vec::new();
            for candidate in placements {
                if let Some(m) = pattern.matches(&world, origin, candidate) {
                    matched_placements.push(m.placement());
                    let k = m.positions("controller").next().unwrap();
                    let h = m.positions("hatch").next().unwrap();
                    seen_controllers_and_hatches.insert((k, h));
                }
            }
            assert_eq!(matched_placements, vec![placement]);
        }

        // All 8 placements produce distinct world positions for (controller, hatch).
        assert_eq!(seen_controllers_and_hatches.len(), 8);

        // Spot-check Clockwise90 (unmirrored): local [x, y, z] -> [-z, y, x]
        // controller [2, 0, 0] -> origin + [0, 0, 2] = [5, 10, -1]
        // hatch      [0, 1, 1] -> origin + [-1, 1, 0] = [4, 11, -3]
        assert_eq!(
            placed_position(
                origin,
                PatternPlacement::rotated(StructureRotation::Clockwise90),
                [2, 0, 0]
            ),
            Some([5, 10, -1])
        );
        assert_eq!(
            placed_position(
                origin,
                PatternPlacement::rotated(StructureRotation::Clockwise90),
                [0, 1, 1]
            ),
            Some([4, 11, -3])
        );
    }

    #[test]
    fn reports_the_construction_failure_it_names() {
        let legend = Legend::new().with('C', CellMatcher::Block(CASING_BLOCK));

        let empty_layers = Pattern::new(&[], &legend).unwrap_err();
        assert_eq!(empty_layers, PatternError::Empty);
        assert!(empty_layers.to_string().contains("empty"));

        assert_eq!(Pattern::new(&[&[]], &legend), Err(PatternError::Empty));
        assert_eq!(Pattern::new(&[&[""]], &legend), Err(PatternError::Empty));

        let uneven_layer = Pattern::new(&[&["CC", "CC"], &["CC"]], &legend).unwrap_err();
        assert_eq!(
            uneven_layer,
            PatternError::UnevenLayer {
                layer: 1,
                expected_rows: 2,
                actual_rows: 1,
            }
        );
        assert!(uneven_layer.to_string().contains("layer 1"));

        let uneven_row_short = Pattern::new(&[&["CC", "C"]], &legend).unwrap_err();
        assert_eq!(
            uneven_row_short,
            PatternError::UnevenRow {
                layer: 0,
                row: 1,
                expected_cols: 2,
                actual_cols: 1,
            }
        );
        assert!(uneven_row_short.to_string().contains("row 1"));

        let uneven_row_long = Pattern::new(&[&["CC", "CCC"]], &legend).unwrap_err();
        assert_eq!(
            uneven_row_long,
            PatternError::UnevenRow {
                layer: 0,
                row: 1,
                expected_cols: 2,
                actual_cols: 3,
            }
        );

        let unknown = Pattern::new(&[&["CC", "CX"]], &legend).unwrap_err();
        assert_eq!(
            unknown,
            PatternError::UnknownSymbol {
                symbol: 'X',
                layer: 0,
                row: 1,
                col: 1,
            }
        );
        assert!(unknown.to_string().contains("'X'"));

        let too_large = PatternError::TooLarge {
            size: [i32::MAX as usize + 1, 1, 1],
        };
        assert!(too_large.to_string().contains("i32::MAX"));
    }

    #[test]
    fn matches_level_returns_none_without_readable_blocks() {
        struct EmptyHost;
        impl Host for EmptyHost {}
        mod_api::impl_host_areas!(EmptyHost);

        let legend = Legend::new().with('C', CellMatcher::Block(CASING_BLOCK));
        let pattern = Pattern::new(&[&["C"]], &legend).expect("valid pattern");
        let level = LevelRef::new(WorldEpoch(1), DimensionKey(0));
        assert!(
            pattern
                .matches_level(level, &EmptyHost, [0, 64, 0], PatternPlacement::IDENTITY)
                .is_none()
        );
    }
}
