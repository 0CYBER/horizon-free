//! Chunk aliases: a level whose chunk positions name other, stored chunks.
//!
//! A level may say that chunk (`cx`, `cz`) is the same chunk as a stored one, moved by a whole
//! number of chunks: a block at any alias of a position is the block stored at the stored one.
//! The level keeps each stored chunk once, and everything keyed by a position (chunks, blocks,
//! block entities, scheduled ticks, block events) reads and writes it from any alias. A level
//! whose X repeats is one alias; a torus or two linked regions are others. Vanilla levels have
//! none, and every lookup then takes the path it always did.

use std::sync::Arc;

/// Which stored chunk each chunk position of a level names.
pub trait ChunkAlias: std::fmt::Debug + Send + Sync {
    /// The stored chunk that chunk (`cx`, `cz`) names: itself, when it is stored. Pure, and
    /// stored chunks name themselves (`stored(stored(c)) == stored(c)`).
    fn stored(&self, cx: i32, cz: i32) -> [i32; 2];
}

/// A level's chunk alias, or none: what storage keys by. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct LevelAlias(Option<Arc<dyn ChunkAlias>>);

impl LevelAlias {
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

    /// A stand-in: X repeats every `.0` chunks.
    #[derive(Debug)]
    struct RepeatX(i32);
    impl ChunkAlias for RepeatX {
        fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
            [cx.rem_euclid(self.0), cz]
        }
    }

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
    }
}
