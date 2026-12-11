//! An answer about the blocks of a box of cells that stays true until a block of the box may have changed: kept with
//! what the world says about its writes (`World::region_stamp`: identity and write count of each block container
//! the box reaches, and the columns found missing; `ChunkMap::touch_cursor`: no column handed out mutably, inserted
//! or removed since, so not even the stamp is read again).

use crate::world::{RegionStamp, World};

/// What a pure question about the cells `lo..=hi` was answered for: `key` (whatever else the question took, as
/// bits) and the block table `facts` (where it is and how many states it has).
#[derive(Clone, Copy, Debug)]
pub struct BoxMemo {
    key: [u64; 3],
    facts: (usize, usize),
    lo: [i32; 3],
    hi: [i32; 3],
    cursor: (u64, u64),
    stamp: RegionStamp,
}

impl BoxMemo {
    /// The memo of an answer just worked out from the cells `lo..=hi` as they are now. None when the box reaches
    /// more containers than a stamp holds.
    pub fn keep(
        world: &World,
        key: [u64; 3],
        facts: (usize, usize),
        lo: [i32; 3],
        hi: [i32; 3],
    ) -> Option<Self> {
        Some(Self {
            key,
            facts,
            lo,
            hi,
            cursor: world.chunks.touch_cursor(),
            stamp: world.region_stamp(lo, hi)?,
        })
    }

    /// Whether the answer is still the one a new look would give: the same `key` and table, and no cell of the box
    /// written since (the chunk map not touched, or the box's containers the same with the same writes, which
    /// brings the cursor on).
    pub fn holds(&mut self, world: &World, key: [u64; 3], facts: (usize, usize)) -> bool {
        if self.key != key || self.facts != facts {
            return false;
        }
        let cursor = world.chunks.touch_cursor();
        if self.cursor == cursor {
            return true;
        }
        if world.region_stamp(self.lo, self.hi) == Some(self.stamp) {
            self.cursor = cursor;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    fn world() -> World {
        let mut w = World::new(BlockStateId(0), 0);
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1), (5, 5)] {
            w.chunks
                .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
        }
        w
    }

    /// Whether the box holds a block of state 1: the question the memo is tried with.
    fn holds_one(w: &World, lo: [i32; 3], hi: [i32; 3]) -> bool {
        (lo[0]..=hi[0])
            .flat_map(|x| {
                (lo[1]..=hi[1]).flat_map(move |y| (lo[2]..=hi[2]).map(move |z| (x, y, z)))
            })
            .any(|(x, y, z)| w.block(x, y, z) == BlockStateId(1))
    }

    /// Through writes in and around the box, a chunk replaced, a new key and another table: a memo that holds
    /// gives the answer of a new look, and one that does not is made again from the new look.
    #[test]
    fn a_kept_answer_holds_exactly_while_a_look_would_give_it_again() {
        let mut w = world();
        let (lo, hi) = ([10, 0, 10], [12, 2, 12]);
        let facts = (0x1000, 4);
        let key = [1, 2, 3];
        assert!(!holds_one(&w, lo, hi));
        let mut memo = BoxMemo::keep(&w, key, facts, lo, hi).unwrap();
        assert!(memo.holds(&w, key, facts), "nothing happened");
        // A write far away, and in the same column but another section: the box is as it was.
        w.set(80, 0, 80, BlockStateId(1)).unwrap();
        assert!(memo.holds(&w, key, facts));
        w.set(12, 100, 12, BlockStateId(1)).unwrap();
        assert!(memo.holds(&w, key, facts));
        assert!(
            memo.holds(&w, key, facts),
            "and again, with the cursor brought on"
        );
        // The key and the table are part of the question.
        assert!(!memo.holds(&w, [1, 2, 4], facts));
        assert!(!memo.holds(&w, key, (0x1000, 5)));
        // A write in the box's section, in the box or beside it: the memo no longer holds, and the look decides.
        w.set(15, 1, 15, BlockStateId(1)).unwrap();
        assert!(!memo.holds(&w, key, facts), "a write in the box's section");
        assert!(!holds_one(&w, lo, hi), "though the box is still empty");
        let mut memo = BoxMemo::keep(&w, key, facts, lo, hi).unwrap();
        assert!(memo.holds(&w, key, facts));
        w.set(11, 1, 11, BlockStateId(1)).unwrap();
        assert!(!memo.holds(&w, key, facts));
        assert!(holds_one(&w, lo, hi), "and now it holds a block");
        // A chunk replaced by an equal copy, a column loaded that the box reached.
        let mut memo = BoxMemo::keep(&w, key, facts, lo, hi).unwrap();
        w.chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        assert!(!memo.holds(&w, key, facts));
        let far = ([200, 0, 200], [201, 3, 201]);
        let mut memo = BoxMemo::keep(&w, key, facts, far.0, far.1).unwrap();
        w.chunks
            .insert((12, 12), Arc::new(crate::chunk::Chunk::empty(12, 12)));
        assert!(!memo.holds(&w, key, facts));
        // A box of too many sections is never kept.
        assert!(BoxMemo::keep(&w, key, facts, [0, -64, 0], [40, 300, 40]).is_none());
    }
}
