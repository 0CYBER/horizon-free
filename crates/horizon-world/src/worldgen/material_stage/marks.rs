//! What the column walk writes, kept until every column is walked: a section's blocks lie in rows
//! along x, so writing them a column at a time costs several times as much.
use super::{MaterialConditions, SurfaceError};
use crate::{
    chunk::replace::SectionRows,
    registry::BlockStateId,
    worldgen::{
        material_condition::MaterialSurfaceQueries,
        terrain::{TerrainBlockStates, TerrainChunk, TerrainError},
    },
};
use horizon_core::{position::BlockPos, random::RandomSource};

/// The block of a mark.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Marked {
    Block(BlockStateId),
    /// The second block, but where this rule's edges give another one
    /// (`MaterialConditions::edge_rows`).
    Edge(usize, BlockStateId),
}
struct Mark {
    block: Marked,
    /// Per column, `x << 4 | z`: one bit for every y.
    columns: [u16; 256],
}
/// The marks of every section of a chunk. A position has at most one.
pub(super) struct Marks {
    lowest: i32,
    sections: Vec<Vec<Mark>>,
}
fn column(x: i32, z: i32) -> usize {
    ((x & 15) << 4 | (z & 15)) as usize
}
impl Marks {
    pub(super) fn new(min_y: i32, height: i32) -> Self {
        Self {
            lowest: min_y >> 4,
            sections: (0..height >> 4).map(|_| Vec::new()).collect(),
        }
    }
    fn section(&self, y: i32) -> usize {
        ((y >> 4) - self.lowest) as usize
    }
    /// Marks the `len` blocks from `top` down, all inside the chunk and not marked yet.
    #[inline]
    pub(super) fn run(&mut self, [x, top, z]: [i32; 3], len: i32, block: Marked) {
        let (mut top, mut left) = (top, len);
        while left > 0 {
            let take = ((top & 15) + 1).min(left);
            let section = self.section(top);
            let marks = &mut self.sections[section];
            let known = marks.iter().position(|mark| mark.block == block);
            let known = known.unwrap_or_else(|| {
                let columns = [0; 256];
                marks.push(Mark { block, columns });
                marks.len() - 1
            });
            let run = u16::MAX >> (16 - take) << ((top & 15) + 1 - take);
            marks[known].columns[column(x, z)] |= run;
            top -= take;
            left -= take;
        }
    }
    /// The block marked at a position. A block at an edge is given as its fill's.
    pub(super) fn get(&self, [x, y, z]: [i32; 3]) -> Option<BlockStateId> {
        let marks = self.sections.get(self.section(y))?;
        marks
            .iter()
            .find(|mark| mark.columns[column(x, z)] >> (y & 15) & 1 != 0)
            .map(|mark| match mark.block {
                Marked::Block(state) | Marked::Edge(_, state) => state,
            })
    }
    /// Marks a position that may have a mark.
    pub(super) fn replace(&mut self, [x, y, z]: [i32; 3], state: BlockStateId) {
        let section = self.section(y);
        for mark in &mut self.sections[section] {
            mark.columns[column(x, z)] &= !(1 << (y & 15));
        }
        self.run([x, y, z], 1, Marked::Block(state));
    }
    /// Whether `chunk` takes every marked block, so that `write` doesn't stop halfway.
    pub(super) fn check<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
        &self,
        worker: &MaterialConditions<R, S>,
        chunk: &TerrainChunk<'_, B>,
    ) -> Result<(), SurfaceError>
    where
        R::Positional: Clone,
    {
        let known = |block| match block {
            Marked::Block(state) => chunk.knows(state),
            Marked::Edge(rule, fill) => {
                chunk.knows(fill) && worker.edge_states(rule).all(|state| chunk.knows(state))
            }
        };
        if self.sections.iter().flatten().all(|mark| known(mark.block)) {
            return Ok(());
        }
        Err(TerrainError::InvalidState.into())
    }
    /// Writes every mark into `chunk`.
    pub(super) fn write<R: RandomSource, S: MaterialSurfaceQueries, B: TerrainBlockStates>(
        &self,
        worker: &MaterialConditions<R, S>,
        chunk: &mut TerrainChunk<'_, B>,
    ) -> Result<(), SurfaceError>
    where
        R::Positional: Clone,
    {
        let corner = chunk.position();
        let mut blocks: Vec<(BlockStateId, SectionRows)> = Vec::new();
        for (section, marks) in (self.lowest..).zip(&self.sections) {
            if marks.is_empty() {
                continue;
            }
            blocks.clear();
            let mut add = |rows: &SectionRows, state| {
                let Some((_, known)) = blocks.iter_mut().find(|(known, _)| *known == state) else {
                    blocks.push((state, *rows));
                    return;
                };
                for (known, row) in known.as_flattened_mut().iter_mut().zip(rows.as_flattened()) {
                    *known |= row;
                }
            };
            for mark in marks {
                let mut rows = rows_of(&mark.columns);
                match mark.block {
                    Marked::Block(state) => add(&rows, state),
                    Marked::Edge(rule, fill) => {
                        let minimum = BlockPos::new(corner.x << 4, section << 4, corner.z << 4);
                        worker.edge_rows(rule, minimum, &mut rows, &mut add);
                        add(&rows, fill);
                    }
                }
            }
            chunk.write_rows(section << 4, &blocks)?;
        }
        Ok(())
    }
}
/// A section's rows along x from its columns.
fn rows_of(columns: &[u16; 256]) -> SectionRows {
    let mut rows = [[0; 16]; 16];
    for z in 0..16 {
        let mut slab: [u16; 16] = std::array::from_fn(|x| columns[x << 4 | z]);
        if slab
            .iter()
            .fold(true, |same, &bits| same & (bits == slab[0]))
        {
            for (y, rows) in rows.iter_mut().enumerate() {
                rows[z] = 0u16.wrapping_sub(slab[0] >> y & 1);
            }
            continue;
        }
        transpose(&mut slab);
        for (rows, row) in rows.iter_mut().zip(slab) {
            rows[z] = row;
        }
    }
    rows
}
/// Swaps bit `j` of word `i` with bit `i` of word `j`, a power of two at a time.
fn transpose(bits: &mut [u16; 16]) {
    for (step, mask) in [(8, 0x00ff), (4, 0x0f0f), (2, 0x3333), (1, 0x5555u16)] {
        for pair in bits.chunks_exact_mut(step * 2) {
            let (low, high) = pair.split_at_mut(step);
            for (low, high) in low.iter_mut().zip(high) {
                let swap = (*low >> step ^ *high) & mask;
                *high ^= swap;
                *low ^= swap << step;
            }
        }
    }
}
