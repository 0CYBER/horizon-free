//! Far tiles the plan let go, kept a while for a return: a teleport back, a
//! trip out and home again, the far distance lowered and raised. Taken back
//! (`Lod::replan`) instead of sampled again, which costs every far tile its
//! noise, biomes and surface rules a second time.
//!
//! Bounded in time (`KEPT_FOR`) and in memory (`KEPT_BYTES`); past the bytes
//! the finest go first, so the coarse shape of every place nearby stays
//! longest. Nothing is written to disk: the tiles leave with the `Lod`, that
//! is with the world.
use super::{TileColumns, TileKey};
use crate::fast_hash::FxHashMap;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// How long a tile is kept after the plan let it go.
pub(super) const KEPT_FOR: Duration = Duration::from_secs(600);
/// About as many bytes as a 512-chunk view's tiles hold, so one whole place
/// is kept; a far tile is some 20 to 60 KB. The most kept at any far distance.
pub(super) const KEPT_BYTES: usize = 512 << 20;

/// Scales the maximum far-tile retention budget to the RAM the game can use,
/// including any process or control-group limit. Pressure can shrink it further.
pub(super) fn kept_bytes_for_ram(ram_bytes: Option<u64>) -> usize {
    match ram_bytes {
        Some(b) if b <= (4u64 << 30) => 64 << 20,
        Some(b) if b <= (8u64 << 30) => 128 << 20,
        Some(b) if b <= (16u64 << 30) => 256 << 20,
        _ => KEPT_BYTES,
    }
}
/// The tiles a 512-chunk view plans: a smaller view keeps a share of
/// `KEPT_BYTES` as large as its share of these (`KeptTiles::fit_to_view`), so
/// travelling with a short far distance doesn't fill the whole budget.
const VIEW_512_TILES: usize = 4700;

struct Kept {
    columns: Arc<TileColumns>,
    /// Its detail (`Lod::detail_masks`), so refined cells are not asked again.
    mask: Option<[u64; 4]>,
    at: Instant,
    bytes: usize,
}

pub(super) struct KeptTiles {
    tiles: FxHashMap<TileKey, Kept>,
    bytes: usize,
    checked: Instant,
    time: Duration,
    budget: usize,
    max_budget: usize,
    /// The tiles the view plans (`fit_to_view`), and the share of the budget the memory left allows
    /// (`set_scale`, `horizon_threads::memory_budget`).
    view_tiles: usize,
    scale: f64,
    /// The budget fell since the last `trim`: it is due now, not a minute from the last one.
    tighter: bool,
}

impl KeptTiles {
    /// Per-entry overhead in `tiles` (key, value, and hash table control byte),
    /// so empty stand-in tiles still count against the byte budget.
    const ENTRY_BYTES: usize = std::mem::size_of::<(TileKey, Kept)>() + 1;

    pub(super) fn new(time: Duration, budget: usize) -> Self {
        Self {
            tiles: FxHashMap::default(),
            bytes: 0,
            checked: Instant::now(),
            time,
            budget,
            max_budget: budget,
            view_tiles: VIEW_512_TILES,
            scale: 1.0,
            tighter: false,
        }
    }

    /// The budget for a view that plans `tiles`: `max_budget` for a 512-chunk
    /// view, a share of it for a smaller one.
    pub(super) fn fit_to_view(&mut self, tiles: usize) {
        self.view_tiles = tiles;
        self.refit();
    }

    /// The share of the budget the memory left allows: 1 with plenty left, less as the machine runs
    /// out. A smaller one is due a `trim` at once (`due`), so the tiles go before the memory does.
    pub(super) fn set_scale(&mut self, scale: f64) {
        let scale = scale.clamp(0.0, 1.0);
        if (scale - self.scale).abs() < f64::EPSILON {
            return;
        }
        self.tighter |= scale < self.scale;
        self.scale = scale;
        self.refit();
    }

    fn refit(&mut self) {
        let share = (self.max_budget / VIEW_512_TILES)
            .saturating_mul(self.view_tiles)
            .min(self.max_budget);
        self.budget = (share as f64 * self.scale) as usize;
    }

    pub(super) fn len(&self) -> usize {
        self.tiles.len()
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn contains(&self, key: &TileKey) -> bool {
        self.tiles.contains_key(key)
    }

    pub(super) fn keep(&mut self, key: TileKey, columns: Arc<TileColumns>, mask: Option<[u64; 4]>) {
        let bytes = Self::ENTRY_BYTES + columns.heap_bytes();
        let kept = Kept {
            columns,
            mask,
            at: Instant::now(),
            bytes,
        };
        self.bytes += bytes;
        if let Some(old) = self.tiles.insert(key, kept) {
            self.bytes -= old.bytes;
        }
    }

    pub(super) fn take(&mut self, key: &TileKey) -> Option<(Arc<TileColumns>, Option<[u64; 4]>)> {
        let kept = self.tiles.remove(key)?;
        self.bytes -= kept.bytes;
        Some((kept.columns, kept.mask))
    }

    /// Forgets the tiles `stale` picks: their source has more than they hold.
    pub(super) fn forget(&mut self, mut stale: impl FnMut(&TileKey, &TileColumns) -> bool) {
        let bytes = &mut self.bytes;
        self.tiles.retain(|key, kept| {
            let keep = !stale(key, &kept.columns);
            if !keep {
                *bytes -= kept.bytes;
            }
            keep
        });
    }

    /// Whether a minute went by since the last `trim`, or the budget fell since.
    pub(super) fn due(&self) -> bool {
        !self.tiles.is_empty()
            && (self.tighter || self.checked.elapsed() >= Duration::from_secs(60))
    }

    /// Drops the tiles kept past their time, then, past the budget, the
    /// finest and the oldest first.
    pub(super) fn trim(&mut self) {
        self.checked = Instant::now();
        self.tighter = false;
        let (bytes, time) = (&mut self.bytes, self.time);
        self.tiles.retain(|_, kept| {
            let keep = kept.at.elapsed() < time;
            if !keep {
                *bytes -= kept.bytes;
            }
            keep
        });
        if self.bytes <= self.budget {
            return;
        }
        let mut order: Vec<_> = self
            .tiles
            .iter()
            .map(|(key, kept)| (key.level, kept.at, *key))
            .collect();
        order.sort_unstable();
        for (_, _, key) in order {
            if self.bytes <= self.budget {
                break;
            }
            self.take(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lod::{Column, Surface};
    use horizon_world::registry::BlockStateId;

    fn tile(height: i32) -> Arc<TileColumns> {
        Arc::new(TileColumns::filled(&Column::from_surface(Some(Surface {
            height,
            state: BlockStateId(1),
            water: None,
            biome: 0,
        }))))
    }

    fn key(level: u8) -> TileKey {
        TileKey { x: 3, z: -2, level }
    }

    #[test]
    fn a_kept_tile_comes_back_with_its_detail_once() {
        let mut kept = KeptTiles::new(KEPT_FOR, usize::MAX);
        kept.keep(key(0), tile(64), Some([u64::MAX; 4]));
        let (columns, mask) = kept.take(&key(0)).unwrap();
        assert_eq!(columns.surface(0).unwrap().height, 64);
        assert_eq!(mask, Some([u64::MAX; 4]));
        assert!(kept.take(&key(0)).is_none());
        assert_eq!(kept.bytes(), 0);
    }

    #[test]
    fn less_memory_left_shrinks_the_budget_and_makes_a_trim_due() {
        let mut kept = KeptTiles::new(KEPT_FOR, KEPT_BYTES);
        kept.fit_to_view(VIEW_512_TILES);
        for x in 0..8 {
            kept.keep(TileKey { x, z: 0, level: 0 }, tile(64), None);
        }
        assert!(!kept.due(), "a minute has not passed");
        let full = kept.budget;
        kept.set_scale(0.2);
        assert_eq!(kept.budget, (full as f64 * 0.2) as usize);
        assert!(kept.due(), "a smaller budget is trimmed at once");
        // A budget under what is held drops the finest tiles first until it fits.
        kept.budget = kept.bytes() / 2;
        kept.trim();
        assert!(kept.bytes() <= kept.budget);
        assert!(!kept.due());
        // More memory left raises the budget again and needs no trim.
        kept.set_scale(1.0);
        assert_eq!(kept.budget, full);
        assert!(!kept.due());
    }

    #[test]
    fn a_smaller_view_keeps_a_share_of_the_budget() {
        let mut kept = KeptTiles::new(KEPT_FOR, KEPT_BYTES);
        kept.fit_to_view(VIEW_512_TILES);
        assert_eq!(kept.budget, KEPT_BYTES / VIEW_512_TILES * VIEW_512_TILES);
        // A 128-chunk view plans about a sixteenth of the tiles.
        kept.fit_to_view(VIEW_512_TILES / 16);
        assert!(kept.budget <= KEPT_BYTES / 16);
        kept.fit_to_view(VIEW_512_TILES * 4);
        assert_eq!(kept.budget, KEPT_BYTES);
    }

    #[test]
    fn past_the_budget_the_finest_go_first_and_past_the_time_all() {
        let mut kept = KeptTiles::new(KEPT_FOR, usize::MAX);
        kept.keep(key(4), tile(80), None);
        let one = kept.bytes();
        kept.keep(key(0), tile(64), None);
        kept.keep(key(1), tile(70), None);
        kept.budget = one * 2;
        kept.trim();
        assert!(kept.contains(&key(4)) && kept.contains(&key(1)) && !kept.contains(&key(0)));
        assert_eq!(kept.bytes(), one * 2);
        kept.time = Duration::ZERO;
        kept.trim();
        assert_eq!((kept.len(), kept.bytes()), (0, 0));
    }

    #[test]
    fn forgotten_tiles_are_not_taken_back() {
        let mut kept = KeptTiles::new(KEPT_FOR, usize::MAX);
        kept.keep(key(2), tile(64), None);
        kept.keep(key(3), tile(64), None);
        kept.forget(|key, _| key.level == 2);
        assert!(kept.take(&key(2)).is_none());
        assert!(kept.take(&key(3)).is_some());
        assert_eq!(kept.bytes(), 0);
    }

    #[test]
    fn empty_tiles_charge_map_entry_overhead_against_the_budget() {
        let mut kept = KeptTiles::new(KEPT_FOR, usize::MAX);
        let empty = TileColumns::empty();
        kept.keep(key(4), Arc::clone(&empty), None);
        let per_empty = kept.bytes();
        assert_eq!(per_empty, KeptTiles::ENTRY_BYTES + empty.heap_bytes());
        assert!(per_empty > empty.heap_bytes());
        kept.keep(key(0), Arc::clone(&empty), None);
        kept.keep(key(1), Arc::clone(&empty), None);
        kept.budget = per_empty * 2;
        kept.trim();
        assert!(kept.contains(&key(4)) && kept.contains(&key(1)) && !kept.contains(&key(0)));
        assert_eq!(kept.bytes(), per_empty * 2);
    }

    #[test]
    fn kept_bytes_scales_with_system_ram() {
        assert_eq!(super::kept_bytes_for_ram(Some(4 << 30)), 64 << 20);
        assert_eq!(super::kept_bytes_for_ram(Some(8 << 30)), 128 << 20);
        assert_eq!(super::kept_bytes_for_ram(Some(16 << 30)), 256 << 20);
        assert_eq!(super::kept_bytes_for_ram(Some(32 << 30)), KEPT_BYTES);
        assert_eq!(super::kept_bytes_for_ram(None), KEPT_BYTES);
    }
}
