//! Ghost blocks: block states a client mod has drawn in place of the server's
//! (`ClientHost::client_set_block`). They are kept beside the world's chunks and never written
//! into them, so every reader of the world (collision, raycasts, prediction, block entities,
//! light, saved terrain, mods) sees the server's blocks. What draws a block asks here: the mesh
//! jobs, through [`DrawnRegion`], and what hides or shows things behind and at a drawn block,
//! through [`World::drawn_block`].
//!
//! The game thread only keeps the ghosts and says which sections to mesh again. Putting them into
//! a job's columns, and the light into the holes they open, is done by the worker that meshes
//! the first section of the job's column, once for them all.
use crate::{
    chunk::{Chunk, Light},
    fast_hash::FxHashMap,
    mesher::Region,
    section_mask::SectionMask,
    world::World,
};
use horizon_world::registry::BlockStateId;
use std::sync::{Arc, OnceLock};

const SIDES: [[i32; 3]; 6] = [
    [0, 1, 0],
    [0, -1, 0],
    [1, 0, 0],
    [-1, 0, 0],
    [0, 0, 1],
    [0, 0, -1],
];
/// The index here of the section from y 0 up: a level reaches from y -2032 to 2031 at most.
const SECTION_ZERO: i32 = 128;
/// The most ghosts around a column that the game thread draws itself, for a section it meshes in
/// the frame; with more, the workers mesh it.
const DRAWN_INLINE: usize = 4096;

/// The index here of the section holding a height (past the last one below and above all levels).
fn section_of(y: i32) -> usize {
    ((y >> 4) + SECTION_ZERO) as usize
}

fn cell_of([x, y, z]: [i32; 3]) -> usize {
    crate::chunk::index(x & 15, y, z & 15)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ghost {
    state: BlockStateId,
    /// The ghost's light dampening, when it is less than that of the server's block: the cell's
    /// stored light is that of the inside of the server's block (none, in stone), so a mesh job
    /// gives the cell the light that comes in from around it.
    opened: Option<u8>,
    /// Whether the local player's crosshair reads this ghost in place of the world's block
    /// ([`World::set_ghost_targeting`]).
    targeted: bool,
}

/// The ghosts of one section, by cell.
#[derive(Clone)]
struct SectionGhosts {
    cells: FxHashMap<u16, Ghost>,
    /// The cells of the opened ones, a bit each: four words a layer.
    opened: [u64; 64],
}

impl Default for SectionGhosts {
    fn default() -> Self {
        Self {
            cells: FxHashMap::default(),
            opened: [0; 64],
        }
    }
}

impl SectionGhosts {
    fn mark_opened(&mut self, cell: usize, opened: bool) {
        let bit = 1 << (cell & 63);
        self.opened[cell >> 6] &= !bit;
        if opened {
            self.opened[cell >> 6] |= bit;
        }
    }
    fn any_opened(&self) -> bool {
        self.opened != [0; 64]
    }
    /// The opened cells with their dampening.
    fn opened_cells(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        self.cells
            .iter()
            .filter_map(|(&cell, ghost)| Some((usize::from(cell), ghost.opened?)))
    }
    /// Whether an opened cell touches the section on this side (its edge or corner, where more
    /// than one axis is given).
    fn touches(&self, [dx, dy, dz]: [i32; 3]) -> bool {
        let columns = match dx {
            -1 => 0x0001_0001_0001_0001,
            1 => 0x8000_8000_8000_8000,
            _ => u64::MAX,
        };
        self.opened.iter().enumerate().any(|(word, cells)| {
            let (layer, rows) = (word >> 2, word & 3);
            let rows = match dz {
                -1 if rows == 0 => 0xFFFF,
                1 if rows == 3 => 0xFFFF << 48,
                0 => u64::MAX,
                _ => 0,
            };
            (dy != -1 || layer == 0) && (dy != 1 || layer == 15) && cells & columns & rows != 0
        })
    }
}

/// The ghosts of one column, by section ([`section_of`]).
#[derive(Clone, Default)]
struct ColumnGhosts {
    sections: FxHashMap<u8, Arc<SectionGhosts>>,
    /// The sections with opened ghosts.
    opened: SectionMask,
    count: usize,
    /// How many of them the local player's crosshair reads.
    targeted: usize,
}

impl ColumnGhosts {
    fn section(&self, section: usize) -> Option<&SectionGhosts> {
        let section = self.sections.get(&u8::try_from(section).ok()?)?;
        Some(&**section)
    }
    /// Whether the sky can fall on from `section` into the one under it: an opened cell lies on
    /// another across their border.
    fn falls_from(&self, section: usize) -> bool {
        let (Some(upper), Some(lower)) = (
            self.section(section),
            section.checked_sub(1).and_then(|below| self.section(below)),
        ) else {
            return false;
        };
        (upper.opened[..4].iter())
            .zip(&lower.opened[60..])
            .any(|(upper, lower)| upper & lower != 0)
    }
}

/// A level's ghost blocks, by stored column and section. Those are shared with the mesh jobs and
/// cullers that hold them, so that a change copies a section of them at most.
#[derive(Clone, Default)]
pub struct GhostBlocks {
    columns: FxHashMap<(i32, i32), Arc<ColumnGhosts>>,
    /// Counts the changes, for what keeps an answer about the drawn blocks.
    revision: u64,
    /// The sections where the light in opened ghosts may have changed, since
    /// [`World::remesh_opened_ghosts`].
    relit: FxHashMap<(i32, i32), SectionMask>,
    /// How many ghosts the local player's crosshair reads.
    targeted: usize,
}

impl GhostBlocks {
    /// Asked once before a loop that would ask for ghosts, not in it.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// The state drawn at a stored position in place of the server's.
    #[inline]
    pub fn at(&self, pos: [i32; 3]) -> Option<BlockStateId> {
        self.ghost(pos).map(|ghost| ghost.state)
    }
    fn ghost(&self, pos: [i32; 3]) -> Option<Ghost> {
        self.columns
            .get(&(pos[0] >> 4, pos[2] >> 4))?
            .section(section_of(pos[1]))?
            .cells
            .get(&(cell_of(pos) as u16))
            .copied()
    }
    /// Puts a ghost at a stored position of a level, or takes the one there away.
    fn put(&mut self, pos: [i32; 3], ghost: Option<Ghost>) {
        let (key, index, cell) = ((pos[0] >> 4, pos[2] >> 4), section_of(pos[1]), cell_of(pos));
        let column = Arc::make_mut(self.columns.entry(key).or_default());
        let section = Arc::make_mut(column.sections.entry(index as u8).or_default());
        let old = match ghost {
            Some(ghost) => section.cells.insert(cell as u16, ghost),
            None => section.cells.remove(&(cell as u16)),
        };
        section.mark_opened(cell, ghost.is_some_and(|ghost| ghost.opened.is_some()));
        if section.any_opened() {
            column.opened.insert(index);
        } else {
            column.opened.remove(index);
        }
        if section.cells.is_empty() {
            column.sections.remove(&(index as u8));
        }
        column.count = column.count + usize::from(ghost.is_some()) - usize::from(old.is_some());
        let targeted =
            |ghost: Option<Ghost>| usize::from(ghost.is_some_and(|ghost| ghost.targeted));
        column.targeted = column.targeted + targeted(ghost) - targeted(old);
        self.targeted = self.targeted + targeted(ghost) - targeted(old);
        if column.count == 0 {
            self.columns.remove(&key);
        }
    }
    /// The light in the opened cells of a section changed.
    fn relight(&mut self, column: (i32, i32), section: usize) {
        self.relit.entry(column).or_default().insert(section);
    }
}

/// The 3x3 columns a mesh job reads: the world's, with the ghosts drawn over them.
pub(crate) struct DrawnRegion {
    stored: Region,
    ghosts: Option<Box<RegionGhosts>>,
}

struct RegionGhosts {
    columns: [[Option<Arc<ColumnGhosts>>; 3]; 3],
    /// Whether the level has a sky.
    sky_light: bool,
    drawn: OnceLock<Region>,
}

struct OpenedLight {
    dampening: u8,
    /// Block and sky light, respectively.
    levels: [u8; 2],
}

impl DrawnRegion {
    /// `stored`: the world's columns around column (`x`, `z`).
    pub(crate) fn new(world: &World, x: i32, z: i32, stored: Region) -> Self {
        let ghosts = (!world.ghosts.is_empty())
            .then(|| {
                let columns = std::array::from_fn(|dz| {
                    std::array::from_fn(|dx| {
                        let column = (x + dx as i32 - 1, z + dz as i32 - 1);
                        let column = world.chunks.canonical(column);
                        world.ghosts.columns.get(&column).cloned()
                    })
                });
                RegionGhosts {
                    columns,
                    sky_light: world.shape.sky_light,
                    drawn: OnceLock::new(),
                }
            })
            .filter(|ghosts| ghosts.columns.iter().flatten().any(Option::is_some))
            .map(Box::new);
        Self { stored, ghosts }
    }
    /// The columns as they are drawn. The first call puts the ghosts in: for the workers, unless
    /// [`Self::drawn_inline`].
    pub(crate) fn drawn(&self) -> &Region {
        match &self.ghosts {
            Some(ghosts) => ghosts.drawn.get_or_init(|| ghosts.draw(&self.stored)),
            None => &self.stored,
        }
    }
    /// Whether [`Self::drawn`] is little enough work for the game thread.
    pub(crate) fn drawn_inline(&self) -> bool {
        self.ghosts.as_ref().is_none_or(|ghosts| {
            let columns = ghosts.columns.iter().flatten().flatten();
            columns.map(|column| column.count).sum::<usize>() <= DRAWN_INLINE
        })
    }
    pub(crate) fn has_ghosts(&self) -> bool {
        self.ghosts.is_some()
    }
    /// Whether this snapshot can serve another submission for the same centre column.
    pub(crate) fn still_current(&self, world: &World, x: i32, z: i32) -> bool {
        let Some(ghosts) = &self.ghosts else {
            return false;
        };
        if ghosts.sky_light != world.shape.sky_light {
            return false;
        }
        for dz in 0..3 {
            for dx in 0..3 {
                let key = (x + dx as i32 - 1, z + dz as i32 - 1);
                let same_chunk = self.stored[dz][dx]
                    .as_ref()
                    .zip(world.chunks.get(&key))
                    .is_some_and(|(old, current)| Arc::ptr_eq(old, current));
                let key = world.chunks.canonical(key);
                let same_ghosts = match (&ghosts.columns[dz][dx], world.ghosts.columns.get(&key)) {
                    (Some(old), Some(current)) => Arc::ptr_eq(old, current),
                    (None, None) => true,
                    _ => false,
                };
                if !same_chunk || !same_ghosts {
                    return false;
                }
            }
        }
        true
    }
    /// The world's centre column, without ghosts.
    pub(crate) fn stored_center(&self) -> Option<&Chunk> {
        self.stored[1][1].as_deref()
    }
    /// Whether ghosts are drawn in the centre column's section holding `y`.
    pub(crate) fn has_ghosts_at(&self, y: i32) -> bool {
        (self.ghosts.as_ref())
            .and_then(|ghosts| ghosts.columns[1][1].as_ref())
            .is_some_and(|column| column.section(section_of(y)).is_some())
    }
}

impl RegionGhosts {
    fn draw(&self, stored: &Region) -> Region {
        let mut region = stored.clone();
        for (chunk, ghosts) in (region.iter_mut().flatten()).zip(self.columns.iter().flatten()) {
            if let (Some(chunk), Some(ghosts)) = (chunk, ghosts) {
                draw_column(Arc::make_mut(chunk), ghosts);
            }
        }
        self.light_opened(&mut region);
        region
    }

    /// Lets the light around the opened cells into them and on through each other, losing a level
    /// per block as light does (full sky light falls straight down through clear cells without
    /// loss), and writes it into `region`. Light only adds: a cell keeps what it had.
    fn light_opened(&self, region: &mut Region) {
        let mut opened = self.opened_light(region);
        if self.sky_light {
            spread(&mut opened, true);
        }
        spread(&mut opened, false);
        for (dz, row) in self.columns.iter().enumerate() {
            for (dx, column) in row.iter().enumerate() {
                let (Some(column), Some(chunk)) = (column, &mut region[dz][dx]) else {
                    continue;
                };
                for index in column.opened.iter() {
                    let y = (index as i32 - SECTION_ZERO) * 16;
                    let (Some(ghosts), Some(section)) =
                        (column.section(index), chunk.section_index(y))
                    else {
                        continue;
                    };
                    let mut light = chunk.sections[section].light.to_array();
                    let mut raised = false;
                    for (cell, _) in ghosts.opened_cells() {
                        let at = region_position(dx as i32, dz as i32, y, cell);
                        let [block, sky] = opened[&at].levels;
                        let lit = sky << 4 | block;
                        raised |= light[cell] != lit;
                        light[cell] = lit;
                    }
                    if raised {
                        let sections = &mut Arc::make_mut(chunk).sections;
                        Arc::make_mut(&mut sections[section]).light = Light::packed(light);
                    }
                }
            }
        }
    }

    /// Seeds the light only at openings, including light entering from their stored neighbours.
    fn opened_light(&self, region: &Region) -> FxHashMap<[i32; 3], OpenedLight> {
        let mut opened = FxHashMap::default();
        self.each_opened(|at, dampening| {
            let light = light_at(region, at).unwrap_or(0);
            opened.insert(
                at,
                OpenedLight {
                    dampening,
                    levels: [light & 15, light >> 4],
                },
            );
        });
        self.each_opened(|at @ [x, y, z], dampening| {
            let [mut block, mut sky] = opened[&at].levels;
            for [dx, dy, dz] in SIDES {
                let next = [x + dx, y + dy, z + dz];
                if !opened.contains_key(&next)
                    && let Some(light) = light_at(region, next)
                {
                    // Chunks store full sky light above their top, even in a skyless level.
                    if self.sky_light {
                        sky = sky.max(carried(light >> 4, dampening, dy == 1));
                    }
                    block = block.max(carried(light & 15, dampening, false));
                }
            }
            opened.get_mut(&at).unwrap().levels = [block, sky];
        });
        opened
    }

    /// Every opened cell, x and z from the region's corner, with its dampening.
    fn each_opened(&self, mut visit: impl FnMut([i32; 3], u8)) {
        for (dz, row) in (0..).zip(&self.columns) {
            for (dx, column) in (0..).zip(row) {
                let Some(column) = column else { continue };
                for index in column.opened.iter() {
                    let y = (index as i32 - SECTION_ZERO) * 16;
                    let section = column.section(index).unwrap();
                    for (cell, dampening) in section.opened_cells() {
                        visit(region_position(dx, dz, y, cell), dampening);
                    }
                }
            }
        }
    }
}

fn region_position(dx: i32, dz: i32, y: i32, cell: usize) -> [i32; 3] {
    let cell = cell as i32;
    [
        dx * 16 + (cell & 15),
        y + (cell >> 8),
        dz * 16 + (cell >> 4 & 15),
    ]
}

/// The states of a column's ghosts, written into a mesh job's copy of it.
fn draw_column(chunk: &mut Chunk, ghosts: &ColumnGhosts) {
    for (&index, ghosts) in &ghosts.sections {
        let y = (i32::from(index) - SECTION_ZERO) * 16;
        let Some(section) = chunk.section_index(y) else {
            continue;
        };
        if ghosts.cells.len() < 256 {
            for (&cell, ghost) in &ghosts.cells {
                let cell = i32::from(cell);
                chunk.set(cell & 15, y + (cell >> 8), cell >> 4 & 15, ghost.state.0);
            }
        } else {
            let mut states = [0; 4096];
            chunk.sections[section].unpack(&mut states);
            for (&cell, ghost) in &ghosts.cells {
                states[usize::from(cell)] = ghost.state.0;
            }
            chunk.replace_blocks(section, &states);
        }
    }
}

/// The stored light at a position counted from the region's corner; `None` beside the region.
fn light_at(region: &Region, [x, y, z]: [i32; 3]) -> Option<u8> {
    let chunk = region
        .get(usize::try_from(z >> 4).ok()?)?
        .get(usize::try_from(x >> 4).ok()?)?
        .as_deref()?;
    Some(chunk.light(x & 15, y, z & 15))
}

/// The level that comes into a cell from beside it, or for the sky's light from above (`falls`).
fn carried(level: u8, dampening: u8, falls: bool) -> u8 {
    if falls && level == 15 && dampening == 0 {
        15
    } else {
        level.saturating_sub(dampening.max(1))
    }
}

/// Carries one kind of light on from cell to cell, the brightest first, so that each cell is
/// passed on from once.
fn spread(opened: &mut FxHashMap<[i32; 3], OpenedLight>, sky_light: bool) {
    let channel = usize::from(sky_light);
    let mut waiting: [Vec<[i32; 3]>; 16] = Default::default();
    for (&at, cell) in opened.iter() {
        let level = cell.levels[channel];
        if level > 1 {
            waiting[usize::from(level)].push(at);
        }
    }
    for level in (2..16u8).rev() {
        while let Some(at @ [x, y, z]) = waiting[usize::from(level)].pop() {
            if opened[&at].levels[channel] != level {
                continue;
            }
            for [dx, dy, dz] in SIDES {
                let next = [x + dx, y + dy, z + dz];
                let Some(cell) = opened.get_mut(&next) else {
                    continue;
                };
                let lit = carried(level, cell.dampening, sky_light && dy == -1);
                if lit > cell.levels[channel] {
                    cell.levels[channel] = lit;
                    if lit > 1 {
                        waiting[usize::from(lit)].push(next);
                    }
                }
            }
        }
    }
}

impl World {
    /// The state drawn at a position: a client mod's ghost block, else the world's block.
    #[inline]
    pub fn drawn_block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        if let Some(state) = self.ghost_at([x, y, z]) {
            return state;
        }
        self.block(x, y, z)
    }

    /// The state of the ghost block at a position.
    #[inline]
    pub fn ghost_at(&self, [x, y, z]: [i32; 3]) -> Option<BlockStateId> {
        if self.ghosts.is_empty() {
            return None;
        }
        let (x, z) = self.stored_column(x, z);
        self.ghosts.at([x, y, z])
    }

    /// Has `state` drawn at `pos` in place of the world's block, until [`Self::end_ghost`].
    /// Drawing the block the world has there is no ghost and ends the one there was.
    /// `dampening` is the light engine's, by state. False when `pos` is not loaded.
    pub fn set_ghost(
        &mut self,
        [x, y, z]: [i32; 3],
        state: BlockStateId,
        dampening: impl Fn(BlockStateId) -> u8,
    ) -> bool {
        if !self.is_loaded_at(x, y, z) {
            return false;
        }
        let server = self.block(x, y, z);
        if state == server {
            self.end_ghost([x, y, z]);
            return true;
        }
        let through = dampening(state);
        let (x, z) = self.stored_column(x, z);
        let ghost = Ghost {
            state,
            opened: (through < dampening(server)).then_some(through),
            targeted: self.ghosts.ghost([x, y, z]).is_some_and(|g| g.targeted),
        };
        self.put_ghost([x, y, z], Some(ghost));
        true
    }

    /// Has the world's block drawn at `pos` again. False when no ghost was there.
    pub fn end_ghost(&mut self, [x, y, z]: [i32; 3]) -> bool {
        if self.ghosts.is_empty() {
            return false;
        }
        let (x, z) = self.stored_column(x, z);
        self.put_ghost([x, y, z], None)
    }

    /// Has the local player's crosshair read the ghost at `pos` in place of the world's block,
    /// or not. Drawing is unchanged. False when no ghost is there.
    pub fn set_ghost_targeting(&mut self, [x, y, z]: [i32; 3], targeted: bool) -> bool {
        if self.ghosts.is_empty() {
            return false;
        }
        let (x, z) = self.stored_column(x, z);
        let Some(mut ghost) = self.ghosts.ghost([x, y, z]) else {
            return false;
        };
        if ghost.targeted != targeted {
            ghost.targeted = targeted;
            Arc::make_mut(&mut self.ghosts).put([x, y, z], Some(ghost));
        }
        true
    }

    /// Whether any ghost is one the local player's crosshair reads.
    #[inline]
    pub fn has_targeted_ghosts(&self) -> bool {
        self.ghosts.targeted != 0
    }

    /// The state of the ghost at `pos` that the local player's crosshair reads.
    #[inline]
    pub fn targeted_ghost_at(&self, [x, y, z]: [i32; 3]) -> Option<BlockStateId> {
        if self.ghosts.targeted == 0 {
            return None;
        }
        let (x, z) = self.stored_column(x, z);
        let ghost = self.ghosts.ghost([x, y, z])?;
        ghost.targeted.then_some(ghost.state)
    }

    /// Whether the ghost at a stored position changed; what draws it is queued to be meshed again.
    fn put_ghost(&mut self, pos @ [x, y, z]: [i32; 3], ghost: Option<Ghost>) -> bool {
        let old = self.ghosts.ghost(pos);
        if old == ghost {
            return false;
        }
        let ghosts = Arc::make_mut(&mut self.ghosts);
        ghosts.put(pos, ghost);
        ghosts.revision += 1;
        if [old, ghost].iter().flatten().any(|g| g.opened.is_some()) {
            let column = (x >> 4, z >> 4);
            ghosts.relight(column, section_of(y));
            if self.shape.sky_light && y & 15 == 0 {
                // The sky may have fallen into the section below through this cell.
                ghosts.relight(column, section_of(y - 1));
            }
        }
        self.mark_drawn_dirty(x, y, z);
        true
    }

    /// Ends every ghost in a stored column: its chunk goes, or the server sent it again.
    pub fn end_column_ghosts(&mut self, column: (i32, i32)) {
        if !self.ghosts.columns.contains_key(&column) {
            return;
        }
        let ghosts = Arc::make_mut(&mut self.ghosts);
        let Some(ended) = ghosts.columns.remove(&column) else {
            return;
        };
        ghosts.revision += 1;
        ghosts.targeted -= ended.targeted;
        for section in ended.opened.iter() {
            ghosts.relight(column, section);
            if self.shape.sky_light {
                ghosts.relight(column, section.saturating_sub(1));
            }
        }
        for &section in ended.sections.keys() {
            self.mark_around(column, usize::from(section), |_| true);
        }
    }

    /// Ends every ghost: the level is left, or entered again.
    pub fn end_all_ghosts(&mut self) {
        let columns: Vec<_> = self.ghosts.columns.keys().copied().collect();
        for column in columns {
            self.end_column_ghosts(column);
        }
    }

    /// Queues a section to be meshed again, with those around it on the sides `reached` names.
    fn mark_around(
        &mut self,
        (x, z): (i32, i32),
        section: usize,
        reached: impl Fn([i32; 3]) -> bool,
    ) {
        let lowest = section_of(self.bottom_y()) as i32;
        let sections = 0..self.layout().sections() as i32;
        for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
            let column = self.chunks.canonical((x + dx, z + dz));
            if !self.chunks.contains_key(&column) {
                continue;
            }
            for dy in -1..=1 {
                let sy = section as i32 - lowest + dy;
                if sections.contains(&sy) && ([dx, dy, dz] == [0; 3] || reached([dx, dy, dz])) {
                    self.dirty_sections.insert((column.0, sy, column.1));
                }
            }
        }
    }

    /// The stored light in these sections (x, index from the level's bottom, z) changed: the
    /// opened ghosts in them and against them, which let that light in, are drawn again with those
    /// it goes on to.
    pub(crate) fn light_changed_near_ghosts(
        &mut self,
        sections: impl IntoIterator<Item = (i32, i32, i32)>,
    ) {
        if self.ghosts.is_empty() {
            return;
        }
        let lowest = section_of(self.bottom_y()) as i32;
        let mut reached = Vec::new();
        for (x, sy, z) in sections {
            for [dx, dy, dz] in SIDES.into_iter().chain([[0; 3]]) {
                let column = self.chunks.canonical((x + dx, z + dz));
                let section = (sy + lowest + dy) as usize;
                let ghosts = self.ghosts.columns.get(&column);
                if (ghosts.and_then(|ghosts| ghosts.section(section)))
                    .is_some_and(|ghosts| ghosts.touches([-dx, -dy, -dz]))
                {
                    if !self.shape.sky_light {
                        // The 15-block reach is measured from the changed stored light.
                        reached.push((self.chunks.canonical((x, z)), (sy + lowest) as usize));
                        break;
                    }
                    reached.push((column, section));
                }
            }
        }
        if !reached.is_empty() {
            let ghosts = Arc::make_mut(&mut self.ghosts);
            for (column, section) in reached {
                ghosts.relight(column, section);
            }
        }
    }

    /// Queues the sections that show the light in opened ghosts, where changes since the last call
    /// can have reached it: straight down for skylight, and a light level's reach (less than a
    /// section) around. By whole sections, so that the cost is in the
    /// sections and not in the ghosts, and once a frame, however many of them a mod changed.
    pub fn remesh_opened_ghosts(&mut self) {
        if self.ghosts.relit.is_empty() {
            return;
        }
        let relit = std::mem::take(&mut Arc::make_mut(&mut self.ghosts).relit);
        let ghosts = Arc::clone(&self.ghosts);
        let mut shown: FxHashMap<(i32, i32), SectionMask> = FxHashMap::default();
        for ((x, z), mut lit) in relit {
            if self.shape.sky_light
                && let Some(column) = ghosts.columns.get(&(x, z))
            {
                for section in (1..SectionMask::CAPACITY).rev() {
                    if lit.contains(section) && column.falls_from(section) {
                        lit.insert(section - 1);
                    }
                }
            }
            let near: SectionMask = (lit.iter())
                .flat_map(|section| section.saturating_sub(1)..=(section + 1).min(255))
                .collect();
            for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                let key = self.chunks.canonical((x + dx, z + dz));
                if let Some(column) = ghosts.columns.get(&key) {
                    *shown.entry(key).or_default() |= near & column.opened;
                }
            }
        }
        for (key, sections) in shown {
            for section in sections.iter() {
                if let Some(cells) = ghosts.columns[&key].section(section) {
                    self.mark_around(key, section, |side| cells.touches(side));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fast_hash::FxHashSet, streaming::Streaming};

    const AIR: BlockStateId = BlockStateId(0);
    const STONE: BlockStateId = BlockStateId(1);
    const GLASS: BlockStateId = BlockStateId(2);

    fn dampening(state: BlockStateId) -> u8 {
        if state == STONE { 15 } else { 0 }
    }

    /// 3x3 columns, stone and dark below y 64, air under full sky light from there up.
    fn world() -> World {
        let mut world = World::new(AIR, 0);
        for z in -1..=1 {
            for x in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                for section in 0..chunk.section_index(64).unwrap() {
                    chunk.replace_blocks(section, &[STONE.0; 4096]);
                    Arc::make_mut(&mut chunk.sections[section]).light = Light::Uniform(0);
                }
                chunk.lit = true;
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        world
    }

    /// What a mesh job of column (0, 0) reads at a position: the block and its light.
    fn meshed(world: &World, [x, y, z]: [i32; 3]) -> (BlockStateId, u8) {
        let region = Streaming::region(world, 0, 0).unwrap();
        let [row, column] = [z, x].map(|v| ((v >> 4) + 1) as usize);
        let chunk = region.drawn()[row][column].as_deref().unwrap();
        (
            chunk.block(x & 15, y, z & 15),
            chunk.light(x & 15, y, z & 15),
        )
    }

    fn dirty(world: &World) -> Vec<(i32, i32, i32)> {
        let mut dirty: Vec<_> = (world.dirty_sections.columns())
            .flat_map(|((x, z), mask)| mask.iter().map(move |sy| (x, sy as i32, z)))
            .collect();
        dirty.sort_unstable();
        dirty
    }

    #[test]
    fn a_ghost_is_meshed_and_leaves_the_world_as_the_server_has_it() {
        let mut world = world();
        let before = world.chunks.get(&(0, 0)).unwrap().clone();
        assert!(world.set_ghost([0, 70, 5], GLASS, dampening));
        // Its section, and the one across the column's border that may draw a face against it.
        let sy = (70 - world.bottom_y()) >> 4;
        assert_eq!(dirty(&world), [(-1, sy, 0), (0, sy, 0)]);
        assert_eq!(meshed(&world, [0, 70, 5]), (GLASS, 0xF0));
        assert_eq!(world.drawn_block(0, 70, 5), GLASS);
        assert_eq!(world.block(0, 70, 5), AIR);
        assert!(Arc::ptr_eq(world.chunks.get(&(0, 0)).unwrap(), &before));
        assert!(world.light_edits.is_empty() && world.dirty_light.is_empty());

        world.dirty_sections.clear();
        assert!(world.end_ghost([0, 70, 5]));
        assert_eq!(dirty(&world), [(-1, sy, 0), (0, sy, 0)]);
        assert_eq!(meshed(&world, [0, 70, 5]), (AIR, 0xF0));
        assert!(!world.end_ghost([0, 70, 5]));
    }

    #[test]
    fn a_position_that_is_not_loaded_takes_no_ghost() {
        let mut world = world();
        assert!(!world.set_ghost([100, 70, 0], GLASS, dampening));
        assert!(!world.set_ghost([0, world.top_y(), 0], GLASS, dampening));
        assert!(!world.set_ghost([0, world.bottom_y() - 1, 0], GLASS, dampening));
        assert!(world.ghosts.is_empty());
    }

    #[test]
    fn drawing_the_servers_own_block_ends_the_ghost() {
        let mut world = world();
        assert!(world.set_ghost([3, 70, 3], GLASS, dampening));
        assert!(world.set_ghost([3, 70, 3], AIR, dampening));
        assert!(world.ghosts.is_empty());
        assert_eq!(meshed(&world, [3, 70, 3]).0, AIR);
    }

    /// A shaft of air ghosts down through dark stone and along it, over the column's border:
    /// the sky falls down the shaft undimmed and loses a level per block along the tunnel.
    #[test]
    fn light_comes_into_the_hole_an_air_ghost_opens() {
        let mut world = world();
        for y in 60..64 {
            assert!(world.set_ghost([14, y, 8], AIR, dampening));
        }
        for x in 15..18 {
            assert!(world.set_ghost([x, 60, 8], AIR, dampening));
        }
        assert_eq!(meshed(&world, [14, 63, 8]), (AIR, 0xF0));
        assert_eq!(meshed(&world, [14, 60, 8]), (AIR, 0xF0));
        assert_eq!(meshed(&world, [15, 60, 8]), (AIR, 0xE0));
        assert_eq!(meshed(&world, [17, 60, 8]), (AIR, 0xC0));
        // The stone around stays dark, and so does the world's own light.
        assert_eq!(meshed(&world, [13, 60, 8]), (STONE, 0));
        assert_eq!(world.light(14, 60, 8), 0);

        // Closing the shaft at the top darkens what it lit, two sections away too.
        world.remesh_opened_ghosts();
        world.dirty_sections.clear();
        assert!(world.end_ghost([14, 63, 8]));
        world.remesh_opened_ghosts();
        assert_eq!(meshed(&world, [17, 60, 8]), (AIR, 0));
        let sy = (60 - world.bottom_y()) >> 4;
        assert!(dirty(&world).contains(&(1, sy, 0)));
    }

    /// The world's light changes above a shaft's mouth: its far end, a section down, is drawn again.
    #[test]
    fn a_light_change_at_the_mouth_reaches_the_end_of_an_opened_tunnel() {
        let mut world = world();
        for y in 50..64 {
            assert!(world.set_ghost([8, y, 8], AIR, dampening));
        }
        world.remesh_opened_ghosts();
        world.dirty_sections.clear();
        let sy = (64 - world.bottom_y()) >> 4;
        world.light_changed_near_ghosts([(0, sy, 0)]);
        world.remesh_opened_ghosts();
        assert!(dirty(&world).contains(&(0, sy - 1, 0)));
    }

    /// The sky falls down a shaft undimmed however deep it is: closing its top darkens, and so
    /// draws again, every section below, and so does a server's light update at its mouth.
    #[test]
    fn what_happens_at_the_mouth_of_a_deep_shaft_reaches_its_bottom() {
        let mut world = world();
        for y in 0..64 {
            assert!(world.set_ghost([8, y, 8], AIR, dampening));
        }
        world.remesh_opened_ghosts();
        assert_eq!(meshed(&world, [8, 0, 8]), (AIR, 0xF0));
        let sy = |world: &World, y: i32| (y - world.bottom_y()) >> 4;
        let below: Vec<_> = (0..4).map(|s| (0, sy(&world, s * 16), 0)).collect();

        world.dirty_sections.clear();
        let above = sy(&world, 64);
        Streaming::light_updated(&mut world, 0, 0, &[above as usize]);
        world.remesh_opened_ghosts();
        let queued = dirty(&world);
        assert!(below.iter().all(|s| queued.contains(s)), "{queued:?}");

        // The cell at the bottom of a section, so the section under it only hears of it.
        for closed in [63, 48] {
            world.dirty_sections.clear();
            assert!(world.end_ghost([8, closed, 8]));
            world.remesh_opened_ghosts();
            assert_eq!(meshed(&world, [8, 0, 8]), (AIR, 0));
            let queued = dirty(&world);
            assert!(below[..3].iter().all(|s| queued.contains(s)), "{queued:?}");
            assert!(world.set_ghost([8, closed, 8], AIR, dampening));
            world.remesh_opened_ghosts();
        }
    }

    #[test]
    fn block_light_at_a_deep_shaft_only_remeshes_its_mouth_and_mesh_neighbours() {
        let mut world = world();
        world.shape.sky_light = false;
        for y in 0..64 {
            assert!(world.set_ghost([8, y, 8], AIR, dampening));
        }
        world.remesh_opened_ghosts();
        world.dirty_sections.clear();

        let above = (64 - world.bottom_y()) >> 4;
        world.light_changed_near_ghosts([(0, above, 0)]);
        world.remesh_opened_ghosts();
        assert_eq!(
            dirty(&world),
            [(0, above - 2, 0), (0, above - 1, 0), (0, above, 0)]
        );
    }

    #[test]
    fn sparse_openings_at_the_build_limits_only_allocate_light_for_the_two_cells() {
        use crate::chunk::{ColumnLayout, LevelShape};

        let mut world = world();
        let [low, high] = [ColumnLayout::LOWEST_Y, ColumnLayout::HIGHEST_Y];
        world.shape = LevelShape::new(low, high - low + 1, high - low + 1, true, false).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, world.layout());
        for y in [low, high] {
            let section = chunk.section_index(y).unwrap();
            chunk.replace_blocks(section, &[STONE.0; 4096]);
            Arc::make_mut(&mut chunk.sections[section]).light = Light::Uniform(0);
        }
        world.chunks.insert((0, 0), Arc::new(chunk));
        for y in [low, high] {
            assert!(world.set_ghost([8, y, 8], AIR, dampening));
        }

        let region = Streaming::region(&world, 0, 0).unwrap();
        assert!(region.drawn_inline());
        let opened = region.ghosts.as_ref().unwrap().opened_light(&region.stored);
        assert_eq!(opened.len(), 2);
        let drawn = region.drawn()[1][1].as_ref().unwrap();
        assert_eq!(drawn.light(8, low, 8), 0);
        assert_eq!(drawn.light(8, high, 8), 0xF0);
    }

    /// Above its build limit a level without skylight is dark, where its columns end there and
    /// where they are stored on above it (the Nether's): an opened block of its roof takes no
    /// sky light from there, as one of the Overworld's does.
    #[test]
    fn the_sky_lights_the_top_of_a_level_only_where_there_is_one() {
        use crate::chunk::LevelShape;
        let dark = LevelShape {
            sky_light: false,
            ..LevelShape::OVERWORLD
        };
        for (shape, lit) in [
            (dark, 0),
            (LevelShape::NETHER, 0),
            (LevelShape::OVERWORLD, 0xF0),
        ] {
            let mut world = World::new(AIR, 0);
            world.shape = shape;
            for z in -1..=1 {
                for x in -1..=1 {
                    let mut chunk = Chunk::with_layout(x, z, shape.column());
                    for section in 0..chunk.section_index(shape.max_y() - 1).unwrap() + 1 {
                        chunk.replace_blocks(section, &[STONE.0; 4096]);
                        Arc::make_mut(&mut chunk.sections[section]).light = Light::Uniform(0);
                    }
                    world.chunks.insert((x, z), Arc::new(chunk));
                }
            }
            let top = shape.max_y() - 1;
            assert!(world.set_ghost([8, top, 8], AIR, dampening));
            assert_eq!(meshed(&world, [8, top, 8]), (AIR, lit), "{shape:?}");
        }
    }

    /// The light in any holes is what plain relaxation, over and over until nothing changes, gives.
    #[test]
    fn light_in_scattered_holes_is_that_of_a_plain_relaxation() {
        // Glass here dampens like water, so that light also falls through it with loss.
        let dampening = |state| match state {
            STONE => 15,
            GLASS => 1,
            _ => 0,
        };
        let mut world = world();
        let mut random = 1u32;
        let mut opened = std::collections::BTreeMap::new();
        for _ in 0..1500 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = [random >> 8 & 15, random >> 13 & 15, random >> 18 & 15].map(|v| v as i32);
            let at = [at[0] - 8, 48 + at[1], at[2]];
            let state = if random >> 24 & 7 == 0 { GLASS } else { AIR };
            assert!(world.set_ghost(at, state, dampening));
            opened.insert(at, (dampening(state), 0u8));
        }
        loop {
            let mut changed = false;
            for at in opened.keys().copied().collect::<Vec<_>>() {
                let (loss, old) = opened[&at];
                let lit = SIDES.map(|[dx, dy, dz]| {
                    let next = [at[0] + dx, at[1] + dy, at[2] + dz];
                    let sky = match opened.get(&next) {
                        Some(&(_, sky)) => sky,
                        None if next[1] >= 64 => 15,
                        None => 0,
                    };
                    let falls = dy == 1 && sky == 15 && loss == 0;
                    if falls {
                        15
                    } else {
                        sky.saturating_sub(loss.max(1))
                    }
                });
                let lit = lit.into_iter().max().unwrap().max(old);
                changed |= lit != old;
                opened.insert(at, (loss, lit));
            }
            if !changed {
                break;
            }
        }
        for (&at, &(_, sky)) in &opened {
            assert_eq!(meshed(&world, at).1, sky << 4, "at {at:?}");
        }
    }

    /// A job draws the ghosts there were when it was made, whatever a mod does before it runs; a
    /// large volume of them is not for the game thread to draw.
    #[test]
    fn a_mesh_job_keeps_its_ghosts_and_the_workers_draw_the_large_ones() {
        let mut world = world();
        assert!(world.set_ghost([8, 70, 8], GLASS, dampening));
        let region = Streaming::region(&world, 0, 0).unwrap();
        assert!(world.end_ghost([8, 70, 8]));
        let drawn = |region: &DrawnRegion| region.drawn()[1][1].as_ref().unwrap().block(8, 70, 8);
        assert_eq!(drawn(&region), GLASS);
        assert_eq!(drawn(&Streaming::region(&world, 0, 0).unwrap()), AIR);
        assert!(region.drawn_inline());
        for cell in 0..2 * 4096 {
            let at = [cell & 15, 64 + (cell >> 8), cell >> 4 & 15];
            assert!(world.set_ghost(at, GLASS, dampening));
        }
        assert!(!Streaming::region(&world, 0, 0).unwrap().drawn_inline());
        assert!(
            world
                .dirty_sections
                .contains(&(0, (70 - world.bottom_y()) >> 4, 0))
        );
    }

    #[test]
    fn a_column_that_goes_takes_its_ghosts_and_no_others() {
        let mut world = world();
        for x in [-8, 24] {
            assert!(world.set_ghost([x, 70, 8], GLASS, dampening));
        }
        Streaming::take_remote_columns(&mut world, &FxHashSet::from_iter([(1, 0)]));
        assert_eq!(world.drawn_block(24, 70, 8), AIR);
        assert_eq!(world.drawn_block(-8, 70, 8), GLASS);
        world.end_all_ghosts();
        assert!(world.ghosts.is_empty());
    }
}
