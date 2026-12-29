//! Chunk aliases: a level whose chunk positions name other, stored chunks.
//!
//! A level may say that chunk (`cx`, `cz`) is the same chunk as a stored one, moved by a whole
//! number of chunks: a block at any alias of a position is the block stored at the stored one.
//! The level keeps each stored chunk once, and everything keyed by a position (chunks, blocks,
//! block entities, scheduled ticks, block events) reads and writes it from any alias. A level
//! whose X repeats is one alias; a torus is another. An alias moves every chunk near a position
//! with it, so code may map a place's centre and keep its neighbourhood: chunks that name the same
//! stored chunk have neighbours that do too. Vanilla levels have none, and every lookup then takes
//! the path it always did.

use std::sync::Arc;

/// Which stored chunk each chunk position of a level names.
pub trait ChunkAlias: std::fmt::Debug + Send + Sync {
    /// The stored chunk that chunk (`cx`, `cz`) names: itself, when it is stored. Pure, stored
    /// chunks name themselves (`stored(stored(c)) == stored(c)`), and the neighbourhood moves
    /// along: `stored(c + d) == stored(stored(c) + d)` for every offset `d`. One chunk mapped
    /// elsewhere on its own, or two regions linked at a seam, is not an alias.
    fn stored(&self, cx: i32, cz: i32) -> [i32; 2];
    /// Each other position naming stored chunk (`cx`, `cz`) within `reach` chunks (Chebyshev)
    /// of a stored chunk: where the stored chunks meet their aliases. Code that keeps what is near
    /// a place at stored positions asks a stored chunk's nearness at these as well (streaming
    /// keeps a chunk across an aliased edge from the player).
    fn aliases_near(&self, cx: i32, cz: i32, reach: i32, out: &mut dyn FnMut([i32; 2]));
    /// Whether any copy of a stored chunk lies in an inclusive rectangle of chunk coordinates.
    /// Answer without walking the rectangle. Return `None` if a bounded test is unavailable.
    /// The client can still probe small boxes and reduce them by proven periods.
    fn intersects_chunk_box(&self, cx: i32, cz: i32, min: [i32; 2], max: [i32; 2]) -> Option<bool> {
        let _ = (cx, cz, min, max);
        None
    }
    /// The alias of stored chunk (`cx`, `cz`) nearest block point `near` (x, z): the copy meant
    /// when a thing kept at a stored position (a block tick, a piston, a lodestone) acts on
    /// entities, which stay wherever they walked. Itself, by default.
    fn nearest(&self, cx: i32, cz: i32, near: [f64; 2]) -> [i32; 2] {
        let _ = near;
        [cx, cz]
    }
}

/// A level's chunk alias, or none: what storage keys by. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct LevelAlias(Option<Arc<dyn ChunkAlias>>);

impl LevelAlias {
    /// No alias.
    pub const NONE: Self = Self(None);
    pub fn new(alias: Option<Arc<dyn ChunkAlias>>) -> Self {
        #[cfg(debug_assertions)]
        if let Some(alias) = &alias {
            probe_idempotent(alias.as_ref());
        }
        Self(alias)
    }
    /// Whether the level has an alias.
    #[inline(always)]
    pub fn is_some(&self) -> bool {
        self.0.is_some()
    }
    /// Whether two are the same alias (the same value, not merely one that maps alike).
    pub fn same(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    /// The stored chunk chunk (`cx`, `cz`) names.
    #[inline(always)]
    pub fn chunk(&self, cx: i32, cz: i32) -> (i32, i32) {
        match &self.0 {
            None => (cx, cz),
            Some(alias) => {
                let [x, z] = alias.stored(cx, cz);
                (x, z)
            }
        }
    }
    /// [`ChunkAlias::aliases_near`]: none, without an alias.
    #[inline]
    pub fn aliases_near(&self, cx: i32, cz: i32, reach: i32, mut out: impl FnMut((i32, i32))) {
        if let Some(alias) = &self.0 {
            alias.aliases_near(cx, cz, reach, &mut |[x, z]| out((x, z)));
        }
    }
    /// Whether the stored chunk or any copy falls inside an inclusive chunk rectangle.
    /// Only a custom alias can lack a bounded answer.
    #[inline]
    pub fn intersects_chunk_box(
        &self,
        cx: i32,
        cz: i32,
        min: [i32; 2],
        max: [i32; 2],
    ) -> Option<bool> {
        if (min[0]..=max[0]).contains(&cx) && (min[1]..=max[1]).contains(&cz) {
            return Some(true);
        }
        match &self.0 {
            Some(alias) => alias.intersects_chunk_box(cx, cz, min, max),
            None => Some(false),
        }
    }
    /// Block column (`x`, `z`) at its alias nearest the nearest of `near` (block points, such as
    /// the players): where something kept at a stored position acts on entities. Itself without
    /// an alias or points.
    pub fn nearest_block(&self, x: i32, z: i32, near: &[[f64; 2]]) -> (i32, i32) {
        let Some(alias) = &self.0 else {
            return (x, z);
        };
        let (cx, cz) = (x >> 4, z >> 4);
        let [sx, sz] = alias.stored(cx, cz);
        let mut best: Option<(f64, i32, i32)> = None;
        // The chunk whose centre is nearest the point moved by the block's place in its chunk is
        // the one whose copy of the block is nearest the point.
        let local = |b: i32| f64::from(b & 15) + 0.5 - 8.0;
        let (ox, oz) = (local(x), local(z));
        for &point in near {
            let [ix, iz] = alias.nearest(sx, sz, [point[0] - ox, point[1] - oz]);
            let (bx, bz) = (x + ((ix - cx) << 4), z + ((iz - cz) << 4));
            let (dx, dz) = (
                f64::from(bx) + 0.5 - point[0],
                f64::from(bz) + 0.5 - point[1],
            );
            let d = dx * dx + dz * dz;
            if best.is_none_or(|(b, ..)| d < b) {
                best = Some((d, bx, bz));
            }
        }
        best.map_or((x, z), |(_, bx, bz)| (bx, bz))
    }
    /// The stored block column block column (`x`, `z`) names: moved by its chunk's offset.
    #[inline(always)]
    pub fn block(&self, x: i32, z: i32) -> (i32, i32) {
        match &self.0 {
            None => (x, z),
            Some(alias) => {
                // The stored chunk's corner plus the offset in the chunk: no intermediate that
                // can overflow at the ends of the i32 range.
                let [sx, sz] = alias.stored(x >> 4, z >> 4);
                (sx.wrapping_shl(4) | (x & 15), sz.wrapping_shl(4) | (z & 15))
            }
        }
    }
}

/// The simplest alias: X repeats every `.0` chunks, stored at `0..period`. A ring's inside, say.
/// The period must be positive.
#[derive(Debug)]
pub struct RepeatX(pub i32);

impl ChunkAlias for RepeatX {
    fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
        [cx.rem_euclid(self.0), cz]
    }
    fn aliases_near(&self, cx: i32, cz: i32, reach: i32, out: &mut dyn FnMut([i32; 2])) {
        // Every x = cx + k·period in [-reach, period + reach), however many periods that spans.
        let (period, low, high) = (self.0, -reach, self.0 + reach);
        let mut x = cx + (low - cx).div_euclid(period) * period;
        if x < low {
            x += period;
        }
        while x < high {
            if x != cx {
                out([x, cz]);
            }
            x += period;
        }
    }
    fn intersects_chunk_box(&self, cx: i32, cz: i32, min: [i32; 2], max: [i32; 2]) -> Option<bool> {
        // The first X in this residue class at or beyond the low edge.
        let low = i64::from(min[0]);
        let first = low + (i64::from(cx) - low).rem_euclid(i64::from(self.0));
        Some((min[1]..=max[1]).contains(&cz) && first <= i64::from(max[0]))
    }
    fn nearest(&self, cx: i32, cz: i32, near: [f64; 2]) -> [i32; 2] {
        let (period, middle) = (f64::from(self.0) * 16.0, f64::from(cx) * 16.0 + 8.0);
        [
            cx + ((near[0] - middle) / period).round() as i32 * self.0,
            cz,
        ]
    }
}

/// A debug build's check of [`ChunkAlias::stored`]'s contract at a spread of chunks: a stored
/// chunk names itself (`stored(stored(c)) == stored(c)`). An alias that breaks it would move writes
/// to a chunk that maps on again, so it fails here, at level open, not as lost blocks later.
#[cfg(debug_assertions)]
fn probe_idempotent(alias: &dyn ChunkAlias) {
    const AT: [i32; 9] = [i32::MIN, -1_000_003, -4097, -65, -1, 0, 63, 4099, i32::MAX];
    for x in AT {
        for z in AT {
            let [sx, sz] = alias.stored(x, z);
            assert_eq!(
                alias.stored(sx, sz),
                [sx, sz],
                "a chunk alias must map a stored chunk to itself: ({x}, {z}) is stored at \
                 ({sx}, {sz}), which it maps on again"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An alias that maps a stored chunk on again breaks the contract, and a debug build refuses
    /// it at level open.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "must map a stored chunk to itself")]
    fn an_alias_that_maps_a_stored_chunk_on_is_refused() {
        #[derive(Debug)]
        struct Shift;
        impl ChunkAlias for Shift {
            fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
                [cx.wrapping_add(1), cz]
            }
            fn aliases_near(&self, _: i32, _: i32, _: i32, _: &mut dyn FnMut([i32; 2])) {}
        }
        LevelAlias::new(Some(std::sync::Arc::new(Shift)));
    }

    /// A block at the ends of the i32 range maps without overflowing, flooring as below zero.
    #[test]
    fn a_block_at_the_ends_of_the_range_maps_to_its_stored_chunk() {
        let alias = LevelAlias::new(Some(std::sync::Arc::new(RepeatX(4))));
        assert_eq!(alias.block(i32::MIN, 0), (0, 0));
        assert_eq!(alias.block(i32::MAX, -1), (63, -1));
        assert_eq!(alias.block(-1, 5), (63, 5));
    }

    #[test]
    fn no_alias_is_identity_and_blocks_move_by_their_chunks_offset() {
        let none = LevelAlias::default();
        assert_eq!(none.chunk(-9, 4), (-9, 4));
        assert_eq!(none.block(-130, 7), (-130, 7));
        let ring = LevelAlias::new(Some(Arc::new(RepeatX(4))));
        assert_eq!(ring.chunk(5, -2), (1, -2));
        assert_eq!(ring.chunk(-1, 0), (3, 0));
        // Block -1 is in chunk -1, stored as chunk 3: block 63, same Z.
        assert_eq!(ring.block(-1, -20), (63, -20));
        assert_eq!(ring.block(64 + 17, 3), (17, 3));
        assert_eq!(ring.block(17, 3), (17, 3));
        let mut near = Vec::new();
        ring.aliases_near(0, 5, 2, |at| near.push(at));
        ring.aliases_near(2, 5, 2, |at| near.push(at));
        assert_eq!(near, [(4, 5), (-2, 5)]);
        // A reach past a whole period reaches more than one alias each way.
        near.clear();
        ring.aliases_near(0, 5, 5, |at| near.push(at));
        assert_eq!(near, [(-4, 5), (4, 5), (8, 5)]);
    }

    /// A stored block is meant at its alias nearest the nearest player; without an alias, or with
    /// no player, where it is.
    #[test]
    fn a_stored_block_is_meant_at_its_alias_nearest_the_nearest_player() {
        // X repeats every 64 chunks (1024 blocks).
        let ring = LevelAlias::new(Some(Arc::new(RepeatX(64))));
        assert_eq!(ring.nearest_block(100, 7, &[[1124.5, 0.0]]), (1124, 7));
        assert_eq!(ring.nearest_block(100, 7, &[[-1000.0, 0.0]]), (-924, 7));
        assert_eq!(ring.nearest_block(1000, 7, &[[10.0, 0.0]]), (-24, 7));
        // The nearest of two players: the one 300 blocks off, not the one 600 off.
        assert_eq!(
            ring.nearest_block(100, 7, &[[-500.0, 0.0], [400.0, 0.0]]),
            (100, 7)
        );
        assert_eq!(ring.nearest_block(100, 7, &[]), (100, 7));
        // By the block, not its chunk's centre: block 64 is nearer 35 than block 0 is.
        let small = LevelAlias::new(Some(Arc::new(RepeatX(4))));
        assert_eq!(small.nearest_block(0, 0, &[[35.0, 0.5]]), (64, 0));
        assert_eq!(
            LevelAlias::NONE.nearest_block(100, 7, &[[1124.5, 0.0]]),
            (100, 7)
        );
    }
}
