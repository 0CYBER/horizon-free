//! Lazy block collision selection in vanilla cursor/query order. Providers own
//! chunk availability, state metadata, suffocation predicates and context dispatch.
use crate::{collision_context::CollisionContext, registry::BlockStateId};
use horizon_core::{
    geometry::{Aabb, COLLISION_EPSILON, ShapeError, ShapeOp, Vec3, VoxelShape},
    position::{BlockPos, ChunkPos},
};
use std::{
    borrow::Borrow,
    ops::{ControlFlow, Deref},
    rc::Rc,
};

#[derive(Clone, Copy, Debug)]
pub struct CollisionBlock {
    pub state: BlockStateId,
    pub large_collision_shape: bool,
    pub moving_piston: bool,
    /// The shape is empty under every context (air, plants): a scan skips
    /// the block without asking for its shape. Providers whose shapes come
    /// from elsewhere leave it false.
    pub empty_shape: bool,
}

pub trait BlockCollisionWorld {
    type Error;
    type Chunk: Copy;
    /// None is a missing collision chunk; native iteration retries missing chunks.
    fn collision_chunk(&mut self, position: ChunkPos) -> Result<Option<Self::Chunk>, Self::Error>;
    fn collision_block(
        &mut self,
        chunk: Self::Chunk,
        position: BlockPos,
    ) -> Result<CollisionBlock, Self::Error>;
    fn is_suffocating(
        &mut self,
        chunk: Self::Chunk,
        block: CollisionBlock,
        position: BlockPos,
    ) -> Result<bool, Self::Error>;
    /// Query against the global collision world, not the cached chunk provider.
    /// Shapes must preserve canonical block identity (including imported shapes).
    fn context_shape(
        &mut self,
        block: CollisionBlock,
        position: BlockPos,
        context: &CollisionContext<'_>,
    ) -> Result<VoxelShape, Self::Error>;
    /// Visits the contextual collision shape at `position` by reference, avoiding
    /// `Arc<ShapeIdentity>` refcount traffic when the provider already caches the shape.
    fn with_context_shape<R>(
        &mut self,
        block: CollisionBlock,
        position: BlockPos,
        context: &CollisionContext<'_>,
        visit: impl FnOnce(&VoxelShape) -> R,
    ) -> Result<R, Self::Error> {
        let shape = self.context_shape(block, position, context)?;
        Ok(visit(&shape))
    }
    /// Whether a block of the chunk's section `section_y` (block y >> 4) may
    /// have a large collision shape or be a moving piston: the only blocks
    /// the scan keeps outside the box's own cells. False lets the scan pass
    /// that section's outer cells without reading them; true reads them all.
    fn may_reach_out(&mut self, _chunk: Self::Chunk, _section_y: i32) -> Result<bool, Self::Error> {
        Ok(true)
    }
    /// Whether every block of the chunk's section `section_y` has an empty collision shape under
    /// every context (all air): true lets the scan pass that section's cells without reading
    /// them. False, the default, reads every cell.
    fn section_is_empty(
        &mut self,
        _chunk: Self::Chunk,
        _section_y: i32,
    ) -> Result<bool, Self::Error> {
        Ok(false)
    }
    /// True only when a scan of `bounds` would find no shape, told more cheaply than by
    /// scanning, so that a movement or collision check can leave the scan out. False, the
    /// default, leaves it to the scan.
    fn scan_finds_nothing(&mut self, _bounds: Aabb) -> bool {
        false
    }
    /// Whether the chunks `collision_chunk` reports, missing or not, stay as they are for the
    /// whole scan, and asking again has no effect: true lets the scan pass the rest of a row in
    /// a missing chunk without asking, and go back to the chunk it just left without asking
    /// again. False, the default, asks at every cell of a missing chunk and at every change of
    /// chunk, as vanilla's `BlockCollisions` does.
    fn missing_chunks_stay_missing(&self) -> bool {
        false
    }
    /// Whether `block`'s collision shape is the unit cube under every context, so a scan may
    /// build it without asking for it. False, the default, asks.
    fn is_full_cube(&self, _block: CollisionBlock) -> bool {
        false
    }
}

#[derive(Debug)]
pub enum CollisionScanError<E> {
    InvalidBounds,
    TooLarge,
    VisitBudget,
    World(E),
    Shape(ShapeError),
}
impl<E: std::fmt::Display> std::fmt::Display for CollisionScanError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBounds => f.write_str("collision scan bounds must be finite"),
            Self::TooLarge => {
                f.write_str("collision scan exceeds the positive Java-int cursor domain")
            }
            Self::VisitBudget => f.write_str("collision scan candidate budget exhausted"),
            Self::World(error) => error.fmt(f),
            Self::Shape(error) => error.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for CollisionScanError<E> {}

#[derive(Debug)]
pub struct BlockCollisionHit {
    pub position: BlockPos,
    pub shape: VoxelShape,
}

/// Borrowable moved collision shape returned by [`BlockCollisionScan::collect_shared_shapes`].
///
/// Cached multi-cell shapes are held behind a thread-local `Rc<VoxelShape>` so collecting them
/// performs a non-atomic pointer copy instead of an atomic `Arc::clone` (`lock incq`) plus full
/// struct copy.
#[derive(Clone, Debug)]
pub enum ScanShape {
    Owned(VoxelShape),
    Cached(Rc<VoxelShape>),
}
impl Borrow<VoxelShape> for ScanShape {
    #[inline]
    fn borrow(&self) -> &VoxelShape {
        match self {
            Self::Owned(shape) => shape,
            Self::Cached(shape) => shape,
        }
    }
}
impl Deref for ScanShape {
    type Target = VoxelShape;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.borrow()
    }
}

#[derive(Clone, Copy, Debug)]
enum CellError {
    InvalidBounds,
    TooLarge,
}

/// The cursor a scan of `bounds` walks: its padded start, the box's extents in
/// cells and the cell count. `new` and [`scan_cells`] share it, so a caller
/// that sizes a budget from a box counts exactly what the scan will visit.
fn cells(bounds: Aabb) -> Result<(BlockPos, [i32; 3], usize), CellError> {
    let min = bounds.min_position();
    let max = bounds.max_position();
    if !min.is_finite() || !max.is_finite() {
        return Err(CellError::InvalidBounds);
    }
    let start = BlockPos::containing(Vec3::new(min.x - 1.0e-7, min.y - 1.0e-7, min.z - 1.0e-7))
        .offset(-1, -1, -1);
    let end = BlockPos::containing(Vec3::new(max.x + 1.0e-7, max.y + 1.0e-7, max.z + 1.0e-7))
        .offset(1, 1, 1);
    let sizes = [
        end.x.wrapping_sub(start.x).wrapping_add(1),
        end.y.wrapping_sub(start.y).wrapping_add(1),
        end.z.wrapping_sub(start.z).wrapping_add(1),
    ];
    if sizes.iter().any(|size| *size <= 0) {
        return Err(CellError::TooLarge);
    }
    let count = sizes
        .into_iter()
        .try_fold(1u64, |n, size| {
            n.checked_mul(size as u64).filter(|n| *n <= i32::MAX as u64)
        })
        .ok_or(CellError::TooLarge)? as usize;
    Ok((start, sizes, count))
}

/// The cells a scan of `bounds` visits, or `None` for a box `new` refuses
/// (`InvalidBounds`, `TooLarge`): the most a budget can usefully be.
pub fn scan_cells(bounds: Aabb) -> Option<usize> {
    cells(bounds).ok().map(|(_, _, count)| count)
}

/// Sections whose facts a scan remembers: 2 x 2 columns by two
/// sections holds every section of a box up to 16 blocks on each side.
const REACH_SECTIONS: usize = 8;

/// What a scan asked the world about one section, once.
#[derive(Clone, Copy)]
struct SectionFacts {
    at: ChunkPos,
    section_y: i32,
    /// `section_is_empty`.
    empty: bool,
    /// `may_reach_out`; not asked (false) for an empty section, whose cells are all passed.
    reaches: bool,
}

/// Entries of the per-thread cache of moved multi-cell non-full shapes (stairs, slabs, walls, fences...).
/// Storing the moved shape in a thread-local `Rc<VoxelShape>` lets borrowing callers access
/// `&VoxelShape` with zero refcount traffic and lets collecting callers copy an 8-byte non-atomic
/// handle instead of cloning `Arc<ShapeIdentity>` (`lock incq`) and copying the full shape.
const MOVED_SHAPES: usize = 512;
type MovedShapeEntry = (BlockPos, VoxelShape, Rc<VoxelShape>);
type MovedShapes = [Option<MovedShapeEntry>; MOVED_SHAPES];
thread_local! {
    static MOVED_NON_FULL: std::cell::RefCell<Box<MovedShapes>> =
        std::cell::RefCell::new(
            std::iter::repeat_with(|| None)
                .take(MOVED_SHAPES)
                .collect::<Vec<_>>()
                .into_boxed_slice()
                .try_into()
                .unwrap_or_else(|_| unreachable!("MOVED_SHAPES exact length"))
        );
}

#[inline]
fn is_inline_moved_single_cell(offset: Vec3, shape: &VoxelShape) -> bool {
    shape.sizes() == [1, 1, 1]
        && shape.bounds().is_some_and(|b| {
            let lo = b.min_position();
            let hi = b.max_position();
            (lo.x + offset.x >= 1.0 || hi.x + offset.x <= 0.0)
                && (lo.y + offset.y >= 1.0 || hi.y + offset.y <= 0.0)
                && (lo.z + offset.z >= 1.0 || hi.z + offset.z <= 0.0)
        })
}

#[cold]
#[inline(never)]
fn populate_moved_slot(
    entry: &mut Option<MovedShapeEntry>,
    p: BlockPos,
    offset: Vec3,
    shape: &VoxelShape,
) {
    *entry = Some((p, shape.clone(), Rc::new(shape.moved(offset))));
}

/// Visits `shape.moved(offset)` for a non-full `shape` at block `p` by reference, keyed by
/// position and exact unmoved shape identity (`VoxelShape::same_identity`), so context-dependent
/// shapes never alias. Single-cell shapes that move inline without heap allocation bypass the
/// cache so they do not evict multi-cell shapes.
#[inline]
fn with_moved_shape_entry<R>(
    p: BlockPos,
    offset: Vec3,
    shape: &VoxelShape,
    visit: impl FnOnce(&VoxelShape, Option<&Rc<VoxelShape>>) -> R,
) -> R {
    if is_inline_moved_single_cell(offset, shape) {
        let moved = shape.moved(offset);
        return visit(&moved, None);
    }
    let slot = (p.x.wrapping_mul(73_856_093)
        ^ p.y.wrapping_mul(19_349_663)
        ^ p.z.wrapping_mul(83_492_791)) as u32 as usize
        % MOVED_SHAPES;
    MOVED_NON_FULL.with(|cache| {
        let Ok(mut cache) = cache.try_borrow_mut() else {
            let moved = shape.moved(offset);
            return visit(&moved, None);
        };
        let entry = &mut cache[slot];
        let hit = matches!(entry, Some((at, src, _)) if *at == p && src.same_identity(shape));
        if !hit {
            populate_moved_slot(entry, p, offset, shape);
        }
        let cached = &entry.as_ref().expect("populated moved-shape slot").2;
        visit(cached, Some(cached))
    })
}

#[inline]
fn with_moved_shape<R>(
    p: BlockPos,
    offset: Vec3,
    shape: &VoxelShape,
    visit: impl FnOnce(&VoxelShape) -> R,
) -> R {
    with_moved_shape_entry(p, offset, shape, |moved, _| visit(moved))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FastOverlap {
    Inside,
    Outside,
    Boundary,
}

/// Exact zero-allocation classification of `shape.moved(offset).join_is_not_empty(from_box(bounds), AND)`.
/// Returns `Inside` only when some box overlaps `bounds` by strictly more than `2 * COLLISION_EPSILON`
/// on all three axes, `Outside` only when every box is separated by at least `2 * COLLISION_EPSILON`
/// (or `bounds` is degenerate), and `Boundary` in the microscopic `[-2e-7, +2e-7]` band so the caller
/// falls back to the exact `VoxelShape::join_is_not_empty` path.
#[inline]
fn fast_box_overlap(shape: &VoxelShape, offset: Vec3, bounds: Aabb) -> FastOverlap {
    const EPS: f64 = 2.0 * COLLISION_EPSILON;
    let bmin = bounds.min_position();
    let bmax = bounds.max_position();
    if bmax.x - bmin.x < COLLISION_EPSILON
        || bmax.y - bmin.y < COLLISION_EPSILON
        || bmax.z - bmin.z < COLLISION_EPSILON
    {
        return FastOverlap::Outside;
    }
    let mut boundary = false;
    for b in shape.boxes() {
        let lo = b.min_position();
        let hi = b.max_position();
        let ox = (hi.x + offset.x).min(bmax.x) - (lo.x + offset.x).max(bmin.x);
        if ox <= -EPS {
            continue;
        }
        let oy = (hi.y + offset.y).min(bmax.y) - (lo.y + offset.y).max(bmin.y);
        if oy <= -EPS {
            continue;
        }
        let oz = (hi.z + offset.z).min(bmax.z) - (lo.z + offset.z).max(bmin.z);
        if oz <= -EPS {
            continue;
        }
        if ox > EPS && oy > EPS && oz > EPS {
            return FastOverlap::Inside;
        }
        boundary = true;
    }
    if boundary {
        FastOverlap::Boundary
    } else {
        FastOverlap::Outside
    }
}

pub struct BlockCollisionScan<'w, 'c, W: BlockCollisionWorld> {
    world: &'w mut W,
    context: CollisionContext<'c>,
    bounds: Aabb,
    /// `Shapes.create(box)`, built the first time a block's shape is not
    /// the unit cube (finite bounds always make one).
    entity_shape: Option<VoxelShape>,
    only_suffocating: bool,
    start: BlockPos,
    sizes: [usize; 3],
    index: usize,
    /// The cell at `index`, relative to `start` (x fastest, then y, then z).
    cursor: [usize; 3],
    /// Block position of the `cursor` cell, advanced with it instead of
    /// rebuilt from `start` at every cell.
    pos: BlockPos,
    /// Outer-layer count of the `cursor` cell's y and z coordinates: constant
    /// along a row, so a cell's kind is this plus its x outer flag.
    row_outer: usize,
    /// `pos.y >> 4` and `pos.z >> 4` for the `cursor` row and plane: only a
    /// row or plane change can move them, so they are not recomputed per cell.
    section_y: i32,
    chunk_z: i32,
    count: usize,
    budget: usize,
    /// The last cell's chunk and its section's facts: the cells of a row in one chunk share
    /// them, so most cells need one comparison.
    here: Option<(W::Chunk, SectionFacts)>,
    /// The `here` before, with `missing_stays`: a row across a chunk border goes back and forth
    /// between the two.
    there: Option<(W::Chunk, SectionFacts)>,
    /// The facts of the last sections cells were in, replaced in turn. A box
    /// across a chunk border goes back and forth between two columns on every
    /// row, so one remembered section is asked again at each crossing.
    sections: [Option<SectionFacts>; REACH_SECTIONS],
    sections_next: usize,
    /// `missing_chunks_stay_missing`, asked once.
    missing_stays: bool,
    failed: bool,
}
impl<'w, 'c, W: BlockCollisionWorld> BlockCollisionScan<'w, 'c, W> {
    /// Finite bounds and a positive-Java-int candidate volume are supported.
    /// Budget counts every cursor cell, including skipped corners. After an error
    /// iteration terminates; already performed queries are not rolled back.
    pub fn new(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        only_suffocating: bool,
        candidate_budget: usize,
    ) -> Result<Self, CollisionScanError<W::Error>> {
        let (start, sizes, count) = cells(bounds).map_err(|error| match error {
            CellError::InvalidBounds => CollisionScanError::InvalidBounds,
            CellError::TooLarge => CollisionScanError::TooLarge,
        })?;
        let missing_stays = world.missing_chunks_stay_missing();
        Ok(Self {
            world,
            context,
            bounds,
            entity_shape: None,
            only_suffocating,
            start,
            sizes: sizes.map(|s| s as usize),
            index: 0,
            cursor: [0; 3],
            pos: start,
            row_outer: 2,
            section_y: start.y >> 4,
            chunk_z: start.z >> 4,
            count,
            budget: candidate_budget,
            here: None,
            there: None,
            sections: [None; REACH_SECTIONS],
            sections_next: 0,
            missing_stays,
            failed: false,
        })
    }

    /// Boolean collision query with the same cursor, budget, and callback order
    /// as the ordinary iterator. Avoids constructing or cloning moved geometry,
    /// borrowing cached shapes directly when boundary checks are needed.
    pub fn any_collision(
        world: &'w mut W,
        context: CollisionContext<'c>,
        bounds: Aabb,
        only_suffocating: bool,
        candidate_budget: usize,
    ) -> Result<bool, CollisionScanError<W::Error>> {
        let mut scan = Self::new(world, context, bounds, only_suffocating, candidate_budget)?;
        scan.for_each_position(|_| ControlFlow::Break(()))
    }

    /// The cells after the current one (cell `x` of its row, block x `block_x`) that are in the
    /// same row and chunk, never more than the budget has left: what can be passed at once.
    fn rest_in_chunk(&self, x: usize, block_x: i32) -> usize {
        (self.sizes[0] - 1 - x)
            .min(15 - (block_x & 15) as usize)
            .min(self.budget.saturating_sub(self.index))
    }

    /// The chunk and section facts of a cell in another chunk or section than the last one's;
    /// None in a missing chunk.
    fn enter(
        &mut self,
        at: ChunkPos,
        section_y: i32,
    ) -> Result<Option<(W::Chunk, SectionFacts)>, CollisionScanError<W::Error>> {
        if self.missing_stays
            && let Some((chunk, facts)) = self.there
            && facts.at == at
            && facts.section_y == section_y
        {
            std::mem::swap(&mut self.here, &mut self.there);
            return Ok(Some((chunk, facts)));
        }
        let chunk = match self.here {
            Some((chunk, facts)) if facts.at == at => chunk,
            _ => match self
                .world
                .collision_chunk(at)
                .map_err(CollisionScanError::World)?
            {
                Some(chunk) => chunk,
                None => {
                    // Vanilla forgets its chunk after a missing one and asks for it again. With
                    // `missing_stays` asking has no effect: `here` stays, as no cell of the
                    // missing chunk matches it.
                    if !self.missing_stays {
                        self.here = None;
                    }
                    return Ok(None);
                }
            },
        };
        let facts = self.section_facts(at, chunk, section_y)?;
        self.there = self.here;
        self.here = Some((chunk, facts));
        Ok(Some((chunk, facts)))
    }

    /// The facts of the section a cell is in, asked once per section the scan enters.
    fn section_facts(
        &mut self,
        at: ChunkPos,
        chunk: W::Chunk,
        section_y: i32,
    ) -> Result<SectionFacts, CollisionScanError<W::Error>> {
        if let Some(&facts) = self
            .sections
            .iter()
            .flatten()
            .find(|facts| facts.at == at && facts.section_y == section_y)
        {
            return Ok(facts);
        }
        let empty = self
            .world
            .section_is_empty(chunk, section_y)
            .map_err(CollisionScanError::World)?;
        let reaches = !empty
            && self
                .world
                .may_reach_out(chunk, section_y)
                .map_err(CollisionScanError::World)?;
        let facts = SectionFacts {
            at,
            section_y,
            empty,
            reaches,
        };
        self.sections[self.sections_next] = Some(facts);
        self.sections_next = (self.sections_next + 1) % REACH_SECTIONS;
        Ok(facts)
    }

    /// Move to the next row (the cursor's x wrapped): y steps, and z when y
    /// wraps, with `pos` and the row-cached facts following.
    #[inline]
    fn next_row(&mut self) {
        let [_width, height, depth] = self.sizes;
        self.cursor[0] = 0;
        self.pos.x = self.start.x;
        self.cursor[1] += 1;
        self.pos.y = self.pos.y.wrapping_add(1);
        if self.cursor[1] == height {
            self.cursor[1] = 0;
            self.pos.y = self.start.y;
            self.cursor[2] += 1;
            self.pos.z = self.pos.z.wrapping_add(1);
            self.row_outer = 1 + usize::from(self.cursor[2] == depth - 1);
            self.chunk_z = self.pos.z >> 4;
        } else {
            self.row_outer = usize::from(self.cursor[1] == height - 1)
                + usize::from(self.cursor[2] == 0 || self.cursor[2] == depth - 1);
        }
        self.section_y = self.pos.y >> 4;
    }

    /// Move the cursor `n` cells further along its row; `n` must not pass
    /// the row's end.
    fn skip(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.index += n;
        self.cursor[0] += n;
        self.pos.x = self.pos.x.wrapping_add(n as i32);
        if self.cursor[0] == self.sizes[0] {
            self.next_row();
        }
    }

    /// Advances the cursor to the next non-empty candidate block that passes chunk,
    /// section, suffocation, and outer-layer filters.
    #[inline]
    fn next_candidate(
        &mut self,
    ) -> Result<Option<(BlockPos, CollisionBlock)>, CollisionScanError<W::Error>> {
        let width = self.sizes[0];
        // Cells are visited while the budget lasts: running out is the same
        // VisitBudget the per-cell check returned, now without asking twice
        // (against count and budget) at every cell.
        let limit = self.count.min(self.budget);
        while self.index < limit {
            let rel_x = self.cursor[0];
            let p = self.pos;
            let row_outer = self.row_outer;
            let section_y = self.section_y;
            let chunk_position = ChunkPos::new(p.x >> 4, self.chunk_z);
            self.index += 1;
            self.cursor[0] += 1;
            self.pos.x = self.pos.x.wrapping_add(1);
            if self.cursor[0] == width {
                self.next_row();
            }
            // How many of the cell's three coordinates lie on the box's outer layer:
            // the row's y/z count, cached at the row change, plus this cell's x.
            let kind = row_outer + usize::from(rel_x == 0 || rel_x == width - 1);
            if kind == 3 {
                continue;
            }
            let (chunk, facts) = match self.here {
                Some((chunk, facts))
                    if facts.at == chunk_position && facts.section_y == section_y =>
                {
                    (chunk, facts)
                }
                _ => match self.enter(chunk_position, section_y)? {
                    Some(here) => here,
                    None => {
                        // A chunk that stays missing has nothing in the rest of the row's cells
                        // in it: they are passed at once, as a section without blocks is below.
                        if self.missing_stays {
                            let rest = self.rest_in_chunk(rel_x, p.x);
                            self.skip(rest);
                        }
                        continue;
                    }
                },
            };
            // A section whose blocks have no collision shape gives nothing for any cell in it,
            // inner or outer: the rest of the row in it is passed at once (never beyond the
            // budget, which still ends the scan where it would have). A far move's sweep is
            // mostly sky and chunks not loaded.
            if facts.empty {
                let rest = self.rest_in_chunk(rel_x, p.x);
                self.skip(rest);
                continue;
            }
            // An outer cell only counts for a block reaching out of its own
            // cell: most sections hold none, so their outer cells go unread
            // (the result is the same, with a fifth of the block reads for a
            // mob's box).
            if kind != 0 && !facts.reaches {
                // On a row along the box's bottom, top or sides every
                // cell is outer: the rest of it in this chunk is passed
                // at once (never beyond the budget, which still ends the
                // scan where it would have).
                if row_outer != 0 {
                    let rest = self.rest_in_chunk(rel_x, p.x);
                    self.skip(rest);
                }
                continue;
            }
            let block = self
                .world
                .collision_block(chunk, p)
                .map_err(CollisionScanError::World)?;
            if self.only_suffocating
                && !self
                    .world
                    .is_suffocating(chunk, block, p)
                    .map_err(CollisionScanError::World)?
            {
                continue;
            }
            if kind == 1 && !block.large_collision_shape || kind == 2 && !block.moving_piston {
                continue;
            }
            if block.empty_shape {
                continue;
            }
            return Ok(Some((p, block)));
        }
        if self.index < self.count {
            return Err(CollisionScanError::VisitBudget);
        }
        Ok(None)
    }

    /// Visits every colliding block position in vanilla cursor order without constructing or
    /// cloning translated block geometry. Returns `Ok(true)` if `visit` stopped early via
    /// [`ControlFlow::Break`], or `Ok(false)` when the scan finished.
    pub fn for_each_position(
        &mut self,
        mut visit: impl FnMut(BlockPos) -> ControlFlow<()>,
    ) -> Result<bool, CollisionScanError<W::Error>> {
        if self.failed {
            return Ok(false);
        }
        let bounds = self.bounds;
        loop {
            let Some((p, block)) = self.next_candidate().inspect_err(|_| self.failed = true)?
            else {
                return Ok(false);
            };
            let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
            let entity_shape = &mut self.entity_shape;
            let hit = self
                .world
                .with_context_shape(
                    block,
                    p,
                    &self.context,
                    |shape| -> Result<bool, ShapeError> {
                        if shape.is_block() {
                            // Native adds one in floating point, including at i32::MAX.
                            let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
                            return Ok(bounds.intersects_corners(offset, top));
                        }
                        if !shape
                            .bounds()
                            .is_some_and(|b| b.move_by(offset).intersects(bounds))
                        {
                            return Ok(false);
                        }
                        match fast_box_overlap(shape, offset, bounds) {
                            FastOverlap::Outside => Ok(false),
                            FastOverlap::Inside => Ok(true),
                            FastOverlap::Boundary => with_moved_shape(p, offset, shape, |moved| {
                                if moved.is_empty() {
                                    return Ok(false);
                                }
                                let entity_shape = match entity_shape {
                                    Some(shape) => shape,
                                    None => entity_shape.insert(VoxelShape::from_box(bounds)?),
                                };
                                moved.join_is_not_empty(entity_shape, ShapeOp::AND)
                            }),
                        }
                    },
                )
                .map_err(|error| {
                    self.failed = true;
                    CollisionScanError::World(error)
                })?
                .map_err(|error| {
                    self.failed = true;
                    CollisionScanError::Shape(error)
                })?;
            if hit && visit(p).is_break() {
                return Ok(true);
            }
        }
    }

    /// Visits every colliding block in vanilla cursor order, borrowing the translated
    /// `&VoxelShape` directly from the per-thread cache with zero `Arc::clone` traffic.
    /// Returns `Ok(true)` if `visit` stopped early via [`ControlFlow::Break`].
    pub fn for_each_hit(
        &mut self,
        mut visit: impl FnMut(BlockPos, &VoxelShape) -> ControlFlow<()>,
    ) -> Result<bool, CollisionScanError<W::Error>> {
        if self.failed {
            return Ok(false);
        }
        let bounds = self.bounds;
        loop {
            let Some((p, block)) = self.next_candidate().inspect_err(|_| self.failed = true)?
            else {
                return Ok(false);
            };
            let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
            let entity_shape = &mut self.entity_shape;
            let flow = self
                .world
                .with_context_shape(
                    block,
                    p,
                    &self.context,
                    |shape| -> Result<ControlFlow<()>, ShapeError> {
                        if shape.is_block() {
                            // Native adds one in floating point, including at i32::MAX.
                            let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
                            if !bounds.intersects_corners(offset, top) {
                                return Ok(ControlFlow::Continue(()));
                            }
                            let moved = shape.moved(offset);
                            return Ok(visit(p, &moved));
                        }
                        if !shape
                            .bounds()
                            .is_some_and(|b| b.move_by(offset).intersects(bounds))
                        {
                            return Ok(ControlFlow::Continue(()));
                        }
                        match fast_box_overlap(shape, offset, bounds) {
                            FastOverlap::Outside => Ok(ControlFlow::Continue(())),
                            FastOverlap::Inside => {
                                Ok(with_moved_shape(p, offset, shape, |moved| visit(p, moved)))
                            }
                            FastOverlap::Boundary => with_moved_shape(p, offset, shape, |moved| {
                                if moved.is_empty() {
                                    return Ok(ControlFlow::Continue(()));
                                }
                                let entity_shape = match entity_shape {
                                    Some(shape) => shape,
                                    None => entity_shape.insert(VoxelShape::from_box(bounds)?),
                                };
                                if !moved.join_is_not_empty(entity_shape, ShapeOp::AND)? {
                                    return Ok(ControlFlow::Continue(()));
                                }
                                Ok(visit(p, moved))
                            }),
                        }
                    },
                )
                .map_err(|error| {
                    self.failed = true;
                    CollisionScanError::World(error)
                })?
                .map_err(|error| {
                    self.failed = true;
                    CollisionScanError::Shape(error)
                })?;
            if flow.is_break() {
                return Ok(true);
            }
        }
    }

    /// Appends every colliding block's translated shape into `out` using thread-local
    /// [`ScanShape::Cached`] handles for cached multi-cell shapes, avoiding `Arc::clone`
    /// (`lock incq`) in entity movement collection.
    pub fn collect_shared_shapes(
        &mut self,
        out: &mut Vec<ScanShape>,
    ) -> Result<(), CollisionScanError<W::Error>> {
        if self.failed {
            return Ok(());
        }
        if self
            .collect_inner_cells(out)
            .inspect_err(|_| self.failed = true)?
        {
            return Ok(());
        }
        loop {
            let Some((p, block)) = self.next_candidate().inspect_err(|_| self.failed = true)?
            else {
                return Ok(());
            };
            if let Some(shape) = self.shared_shape(p, block)? {
                out.push(shape);
            }
        }
    }

    /// [`Self::collect_shared_shapes`] for a fresh scan whose sections hold no block reaching
    /// out of its cell (a mob's move over ordinary ground): only the cells inside the box's
    /// outer layer can then give a shape, so they are read directly, in the cursor's order
    /// (x fastest, then y, then z), without walking the outer ones. False, having collected
    /// nothing, leaves the scan to the cursor.
    fn collect_inner_cells(
        &mut self,
        out: &mut Vec<ScanShape>,
    ) -> Result<bool, CollisionScanError<W::Error>> {
        if self.index != 0
            || self.only_suffocating
            || !self.missing_stays
            || self.budget < self.count
        {
            return Ok(false);
        }
        let start = self.start;
        let [width, height, depth] = self.sizes.map(|size| size as i32);
        let (Some(end_x), Some(end_y), Some(end_z)) = (
            start.x.checked_add(width - 1),
            start.y.checked_add(height - 1),
            start.z.checked_add(depth - 1),
        ) else {
            return Ok(false);
        };
        // A cursor that wraps past the integer range is narrower than the box: the walk takes it.
        let inner = |a: i32, b: i32| Some((a.checked_add(1)?, b.checked_sub(1)?));
        let (Some((x0, x1)), Some((y0, y1)), Some((z0, z1))) = (
            inner(start.x, end_x),
            inner(start.y, end_y),
            inner(start.z, end_z),
        ) else {
            return Ok(false);
        };
        // The sections of the whole cursor, outer cells included, by column then height.
        let (cx0, cx1) = (start.x >> 4, end_x >> 4);
        let (cz0, cz1) = (start.z >> 4, end_z >> 4);
        let (sy0, sy1) = (start.y >> 4, end_y >> 4);
        if cx1 - cx0 > 1 || cz1 - cz0 > 1 || sy1 - sy0 > 1 {
            return Ok(false);
        }
        // Per column: its chunk, and whether each of the two sections has anything to read.
        let mut columns: [Option<(W::Chunk, [bool; 2])>; 4] = [None; 4];
        for cz in cz0..=cz1 {
            for cx in cx0..=cx1 {
                let Some(chunk) = self
                    .world
                    .collision_chunk(ChunkPos::new(cx, cz))
                    .map_err(CollisionScanError::World)?
                else {
                    continue;
                };
                let mut held = [false; 2];
                for sy in sy0..=sy1 {
                    if self
                        .world
                        .section_is_empty(chunk, sy)
                        .map_err(CollisionScanError::World)?
                    {
                        continue;
                    }
                    if self
                        .world
                        .may_reach_out(chunk, sy)
                        .map_err(CollisionScanError::World)?
                    {
                        return Ok(false);
                    }
                    held[(sy - sy0) as usize] = true;
                }
                columns[((cz - cz0) * 2 + cx - cx0) as usize] = Some((chunk, held));
            }
        }
        self.index = self.count;
        for z in z0..=z1 {
            for y in y0..=y1 {
                let section = ((y >> 4) - sy0) as usize;
                for x in x0..=x1 {
                    let column = (((z >> 4) - cz0) * 2 + (x >> 4) - cx0) as usize;
                    let Some((chunk, held)) = columns[column] else {
                        continue;
                    };
                    if !held[section] {
                        continue;
                    }
                    let p = BlockPos::new(x, y, z);
                    let block = self.world.collision_block(chunk, p).map_err(|error| {
                        self.failed = true;
                        CollisionScanError::World(error)
                    })?;
                    if block.empty_shape {
                        continue;
                    }
                    if let Some(shape) = self.shared_shape(p, block)? {
                        out.push(shape);
                    }
                }
            }
        }
        Ok(true)
    }

    /// The translated shape `block` at `p` adds to a movement's colliders, if it meets the box.
    #[inline]
    fn shared_shape(
        &mut self,
        p: BlockPos,
        block: CollisionBlock,
    ) -> Result<Option<ScanShape>, CollisionScanError<W::Error>> {
        let bounds = self.bounds;
        if self.world.is_full_cube(block) {
            let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
            let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
            return Ok(bounds
                .intersects_corners(offset, top)
                .then(|| ScanShape::Owned(VoxelShape::block().moved(offset))));
        }
        let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let entity_shape = &mut self.entity_shape;
        self.world
            .with_context_shape(
                block,
                p,
                &self.context,
                |shape| -> Result<Option<ScanShape>, ShapeError> {
                    if shape.is_block() {
                        let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
                        if !bounds.intersects_corners(offset, top) {
                            return Ok(None);
                        }
                        return Ok(Some(ScanShape::Owned(shape.moved(offset))));
                    }
                    if !shape
                        .bounds()
                        .is_some_and(|b| b.move_by(offset).intersects(bounds))
                    {
                        return Ok(None);
                    }
                    match fast_box_overlap(shape, offset, bounds) {
                        FastOverlap::Outside => Ok(None),
                        FastOverlap::Inside => Ok(Some(with_moved_shape_entry(
                            p,
                            offset,
                            shape,
                            |moved, cached| match cached {
                                Some(rc) => ScanShape::Cached(Rc::clone(rc)),
                                None => ScanShape::Owned(moved.clone()),
                            },
                        ))),
                        FastOverlap::Boundary => {
                            with_moved_shape_entry(p, offset, shape, |moved, cached| {
                                if moved.is_empty() {
                                    return Ok(None);
                                }
                                let entity_shape = match entity_shape {
                                    Some(shape) => shape,
                                    None => entity_shape.insert(VoxelShape::from_box(bounds)?),
                                };
                                if !moved.join_is_not_empty(entity_shape, ShapeOp::AND)? {
                                    return Ok(None);
                                }
                                Ok(Some(match cached {
                                    Some(rc) => ScanShape::Cached(Rc::clone(rc)),
                                    None => ScanShape::Owned(moved.clone()),
                                }))
                            })
                        }
                    }
                },
            )
            .map_err(|error| {
                self.failed = true;
                CollisionScanError::World(error)
            })?
            .map_err(|error| {
                self.failed = true;
                CollisionScanError::Shape(error)
            })
    }

    fn find_next(&mut self) -> Result<Option<BlockCollisionHit>, CollisionScanError<W::Error>> {
        let bounds = self.bounds;
        loop {
            let Some((p, block)) = self.next_candidate()? else {
                return Ok(None);
            };
            let offset = Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
            let entity_shape = &mut self.entity_shape;
            let moved = self
                .world
                .with_context_shape(
                    block,
                    p,
                    &self.context,
                    |shape| -> Result<Option<VoxelShape>, ShapeError> {
                        if shape.is_block() {
                            // Native adds one in floating point, including at i32::MAX.
                            let top = Vec3::new(offset.x + 1.0, offset.y + 1.0, offset.z + 1.0);
                            if !bounds.intersects_corners(offset, top) {
                                return Ok(None);
                            }
                            return Ok(Some(shape.moved(offset)));
                        }
                        // Shapes whose bounds miss the box share no volume with it:
                        // joinIsNotEmpty(AND) is false without moving them.
                        if !shape
                            .bounds()
                            .is_some_and(|b| b.move_by(offset).intersects(bounds))
                        {
                            return Ok(None);
                        }
                        match fast_box_overlap(shape, offset, bounds) {
                            FastOverlap::Outside => Ok(None),
                            FastOverlap::Inside => {
                                Ok(Some(with_moved_shape(p, offset, shape, VoxelShape::clone)))
                            }
                            FastOverlap::Boundary => with_moved_shape(p, offset, shape, |moved| {
                                if moved.is_empty() {
                                    return Ok(None);
                                }
                                let entity_shape = match entity_shape {
                                    Some(shape) => shape,
                                    None => entity_shape.insert(VoxelShape::from_box(bounds)?),
                                };
                                if !moved.join_is_not_empty(entity_shape, ShapeOp::AND)? {
                                    return Ok(None);
                                }
                                Ok(Some(moved.clone()))
                            }),
                        }
                    },
                )
                .map_err(CollisionScanError::World)?
                .map_err(CollisionScanError::Shape)?;
            if let Some(shape) = moved {
                return Ok(Some(BlockCollisionHit { position: p, shape }));
            }
        }
    }
}
impl<W: BlockCollisionWorld> Iterator for BlockCollisionScan<'_, '_, W> {
    type Item = Result<BlockCollisionHit, CollisionScanError<W::Error>>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        match self.find_next() {
            Ok(hit) => hit.map(Ok),
            Err(error) => {
                self.failed = true;
                Some(Err(error))
            }
        }
    }
}
impl<W: BlockCollisionWorld> std::iter::FusedIterator for BlockCollisionScan<'_, '_, W> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    fn stair_shape() -> VoxelShape {
        let bottom = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let top = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.5, 0.5),
            Vec3::new(1.0, 1.0, 1.0),
        ))
        .unwrap();
        bottom.join(&top, ShapeOp::OR).unwrap()
    }

    fn alt_stair_shape() -> VoxelShape {
        let bottom = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
        let top = VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.5, 0.0),
            Vec3::new(1.0, 1.0, 0.5),
        ))
        .unwrap();
        bottom.join(&top, ShapeOp::OR).unwrap()
    }

    struct MixedWorld {
        full: VoxelShape,
        stair: VoxelShape,
        slab: VoxelShape,
        use_alt: bool,
        alt_stair: VoxelShape,
        queries: usize,
    }

    impl MixedWorld {
        fn new() -> Self {
            Self {
                full: VoxelShape::block(),
                stair: stair_shape(),
                slab: VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)))
                    .unwrap(),
                use_alt: false,
                alt_stair: alt_stair_shape(),
                queries: 0,
            }
        }

        fn shape_ref(&self, state: BlockStateId) -> &VoxelShape {
            match state.0 {
                1 => &self.full,
                2 if self.use_alt => &self.alt_stair,
                2 => &self.stair,
                _ => &self.slab,
            }
        }
    }

    impl BlockCollisionWorld for MixedWorld {
        type Error = Infallible;
        type Chunk = ();

        fn collision_chunk(&mut self, _: ChunkPos) -> Result<Option<()>, Self::Error> {
            Ok(Some(()))
        }

        fn collision_block(&mut self, _: (), p: BlockPos) -> Result<CollisionBlock, Self::Error> {
            self.queries += 1;
            let state = match (p.y, (p.x + p.z).rem_euclid(3)) {
                (62, _) => 1,
                (63, 0) => 2,
                (63, 1) => 3,
                (63, _) => 1,
                _ => 0,
            };
            Ok(CollisionBlock {
                state: BlockStateId(state),
                large_collision_shape: false,
                moving_piston: false,
                empty_shape: state == 0,
            })
        }

        fn is_suffocating(
            &mut self,
            _: (),
            block: CollisionBlock,
            _: BlockPos,
        ) -> Result<bool, Self::Error> {
            Ok(block.state.0 == 1)
        }

        fn context_shape(
            &mut self,
            block: CollisionBlock,
            _: BlockPos,
            _: &CollisionContext<'_>,
        ) -> Result<VoxelShape, Self::Error> {
            Ok(self.shape_ref(block.state).clone())
        }

        fn with_context_shape<R>(
            &mut self,
            block: CollisionBlock,
            _: BlockPos,
            _: &CollisionContext<'_>,
            visit: impl FnOnce(&VoxelShape) -> R,
        ) -> Result<R, Self::Error> {
            Ok(visit(self.shape_ref(block.state)))
        }
    }

    #[test]
    fn borrow_scan_modes_match_iterator_bit_for_bit() {
        let boxes = [
            // Inside + boundary overlaps on stairs, slabs, and full blocks.
            Aabb::new(Vec3::new(0.2, 63.0, 0.2), Vec3::new(2.8, 64.5, 2.8)),
            // Exact boundary band on stair step (y = 63.5) and slab top.
            Aabb::new(Vec3::new(-0.1, 63.5, 0.45), Vec3::new(1.5, 64.2, 0.55)),
            // Touching only full blocks below.
            Aabb::new(Vec3::new(0.2, 62.5, 0.2), Vec3::new(1.2, 63.0, 1.2)),
            // Air only.
            Aabb::new(Vec3::new(0.2, 65.0, 0.2), Vec3::new(1.2, 66.8, 1.2)),
        ];
        let ctx = CollisionContext::empty(false);
        for bounds in boxes {
            for budget in [0, 1, 5, 19, 64, 10_000] {
                let mut w_iter = MixedWorld::new();
                let expected: Result<Vec<(BlockPos, Vec<Aabb>)>, String> =
                    BlockCollisionScan::new(&mut w_iter, ctx, bounds, false, budget)
                        .unwrap()
                        .map(|r| {
                            r.map(|hit| (hit.position, hit.shape.boxes().to_vec()))
                                .map_err(|e| e.to_string())
                        })
                        .collect();

                let mut w_hit = MixedWorld::new();
                let mut hit_out = Vec::new();
                let hit_res = BlockCollisionScan::new(&mut w_hit, ctx, bounds, false, budget)
                    .unwrap()
                    .for_each_hit(|pos, shape| {
                        hit_out.push((pos, shape.boxes().to_vec()));
                        ControlFlow::Continue(())
                    })
                    .map(|_| hit_out)
                    .map_err(|e| e.to_string());
                assert_eq!(hit_res, expected, "for_each_hit {bounds:?} budget={budget}");
                assert_eq!(w_hit.queries, w_iter.queries);

                let mut w_pos = MixedWorld::new();
                let mut pos_out = Vec::new();
                let pos_res = BlockCollisionScan::new(&mut w_pos, ctx, bounds, false, budget)
                    .unwrap()
                    .for_each_position(|pos| {
                        pos_out.push(pos);
                        ControlFlow::Continue(())
                    })
                    .map(|_| pos_out)
                    .map_err(|e| e.to_string());
                let expected_pos = expected
                    .as_ref()
                    .map(|v| v.iter().map(|(p, _)| *p).collect::<Vec<_>>())
                    .map_err(Clone::clone);
                assert_eq!(
                    pos_res, expected_pos,
                    "for_each_position {bounds:?} budget={budget}"
                );
                assert_eq!(w_pos.queries, w_iter.queries);

                let mut w_shared = MixedWorld::new();
                let mut shared_out = Vec::new();
                let shared_res = BlockCollisionScan::new(&mut w_shared, ctx, bounds, false, budget)
                    .unwrap()
                    .collect_shared_shapes(&mut shared_out)
                    .map(|()| {
                        shared_out
                            .iter()
                            .map(|s| s.boxes().to_vec())
                            .collect::<Vec<_>>()
                    })
                    .map_err(|e| e.to_string());
                let expected_shapes = expected
                    .as_ref()
                    .map(|v| v.iter().map(|(_, b)| b.clone()).collect::<Vec<_>>())
                    .map_err(Clone::clone);
                assert_eq!(
                    shared_res, expected_shapes,
                    "collect_shared_shapes {bounds:?} budget={budget}"
                );
                assert_eq!(w_shared.queries, w_iter.queries);
            }
        }
    }

    #[test]
    fn moved_shape_cache_does_not_alias_distinct_identities_at_same_position() {
        let p = BlockPos::new(12, 63, -7);
        let offset = Vec3::new(12.0, 63.0, -7.0);
        let a = stair_shape();
        let b = alt_stair_shape();

        let boxes_a1 = with_moved_shape(p, offset, &a, |s| s.boxes().to_vec());
        let boxes_a2 = with_moved_shape(p, offset, &a, |s| s.boxes().to_vec());
        let boxes_b = with_moved_shape(p, offset, &b, |s| s.boxes().to_vec());

        assert_eq!(boxes_a1, a.moved(offset).boxes());
        assert_eq!(boxes_a2, boxes_a1);
        assert_eq!(boxes_b, b.moved(offset).boxes());
        assert_ne!(boxes_a1, boxes_b);

        // Verify cached Rc handle reuses the exact same allocation on cache hit.
        let rc1 = with_moved_shape_entry(p, offset, &b, |_, c| Rc::clone(c.unwrap()));
        let rc2 = with_moved_shape_entry(p, offset, &b, |_, c| Rc::clone(c.unwrap()));
        assert!(Rc::ptr_eq(&rc1, &rc2));
    }
}
