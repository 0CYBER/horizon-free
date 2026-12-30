//! A client's relight of the block changes its server sends, spread over frames.
//!
//! They arrive a tick at a time, and flying into new terrain a tick's worth took up to 5 ms of
//! one frame. A frame now lights the changes beside the player and, nearest first, what fits in
//! [`BUDGET`]; the rest waits, and the columns it can reach are not meshed until it is lit.
//! A frame the player edits a block in lights everything, as every other caller of
//! `relight_edits` does.

use super::{FxHashSet, Streaming, World};
use std::time::{Duration, Instant};

/// Render-thread time a frame spends on changes away from the player.
const BUDGET: Duration = Duration::from_micros(500);
/// Changes left over this long (one tick) are all lit, however many there are.
const MAX_WAIT: Duration = Duration::from_millis(50);
/// Changes a slice takes before it may stop at the end of a column.
const SLICE: usize = 32;
/// The most changes one slice holds: a column with a longer run is split.
const SLICE_MAX: usize = 64;

/// The changes left over, nearest first.
#[derive(Default)]
pub(super) struct LightBacklog {
    pub(super) positions: Vec<(i32, i32, i32)>,
    since: Option<Instant>,
    /// The columns around them.
    held: FxHashSet<(i32, i32)>,
}

impl LightBacklog {
    /// Whether column `key`'s light can still change: not to be meshed yet.
    pub(super) fn holds(&self, key: (i32, i32)) -> bool {
        self.held.contains(&key)
    }

    /// The changes left over, which the caller lights now.
    pub(super) fn take(&mut self) -> Vec<(i32, i32, i32)> {
        self.since = None;
        self.held.clear();
        std::mem::take(&mut self.positions)
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.positions.shrink_to_fit();
        self.held.shrink_to_fit();
    }
}

impl Streaming {
    /// Lights the changes left over before the light of one of columns `keys` is
    /// replaced or unloaded, if they reach it: a relight follows the old light, so
    /// run after, it would leave that light behind in the columns around.
    pub fn light_backlog_first(
        &mut self,
        world: &mut World,
        keys: impl IntoIterator<Item = (i32, i32)>,
    ) {
        if keys.into_iter().any(|key| self.light_backlog.holds(key)) {
            let positions = self.light_backlog.take();
            self.relight_positions(world, &positions);
        }
    }

    /// [`Streaming::relight_edits`] for a client between frames.
    pub(super) fn relight_arrivals(&mut self, world: &mut World) {
        self.relight_within(world, BUDGET);
    }

    fn relight_within(&mut self, world: &mut World, budget: Duration) {
        if world.light_edits.is_empty() && self.light_backlog.positions.is_empty() {
            return;
        }
        let since = self.light_backlog.since;
        // The player's own edits are lit in the frame they are made.
        if !world.immediate_sections.is_empty()
            || since.is_some_and(|since| since.elapsed() >= MAX_WAIT)
        {
            return self.relight_edits(world);
        }
        let edited = self.take_edits(world);
        let mut positions = self.light_backlog.take();
        positions.extend(edited);
        let center = self.center;
        let rings = |&(x, _, z): &(i32, i32, i32)| {
            ((x >> 4) - center.0).abs().max(((z >> 4) - center.1).abs())
        };
        positions.sort_by_key(|p| (rings(p), p.0 >> 4, p.2 >> 4));
        // The player's column and the eight around it never wait.
        let near = positions.partition_point(|p| rings(p) <= 1);
        let start = Instant::now();
        let mut done = 0;
        while done < positions.len() {
            if done >= near && done > 0 && start.elapsed() >= budget {
                break;
            }
            let end = if done < near {
                near
            } else {
                slice_end(&positions, done)
            };
            self.relight_positions(world, &positions[done..end]);
            done = end;
        }
        positions.drain(..done);
        if positions.is_empty() {
            return;
        }
        for &(x, _, z) in &positions {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = ((x >> 4) + dx, (z >> 4) + dz);
                    self.light_backlog.held.insert(world.chunks.canonical(key));
                }
            }
        }
        self.light_backlog.positions = positions;
        self.light_backlog.since = since.or(Some(start));
    }
}

/// Where the slice starting at `done` ends in `positions`, which are sorted by
/// ring and then column. A slice holds up to [`SLICE_MAX`] changes and stops at
/// a column boundary once it holds [`SLICE`] (or before a whole column that no
/// longer fits), so a column's changes are lit in one call and the next slice
/// does not load and store its sections again. Only a column whose own run is
/// longer than [`SLICE_MAX`] is split, into chunks of [`SLICE_MAX`]. A column
/// that does not fit after a short one ends the slice before it, even under
/// [`SLICE`].
fn slice_end(positions: &[(i32, i32, i32)], done: usize) -> usize {
    let column = |p: &(i32, i32, i32)| (p.0 >> 4, p.2 >> 4);
    // No run past the slice's capacity can change where this slice ends.
    let limit = positions.len().min(done + SLICE_MAX);
    let mut end = done;
    while end < limit {
        let at = column(&positions[end]);
        let mut run_end = end + 1;
        while run_end < limit && column(&positions[run_end]) == at {
            run_end += 1;
        }
        // The run goes on past `limit`, so either this column alone fills the
        // slice or it does not fit whole in what is left of it.
        let continues =
            run_end == limit && limit < positions.len() && column(&positions[limit]) == at;
        if end == done {
            if continues {
                return limit;
            }
            end = run_end;
        } else if continues {
            break;
        } else {
            end = run_end;
        }
        if end - done >= SLICE {
            break;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        light::tests::{AIR, TORCH},
        streaming::relight_now::tests::Level,
    };
    use horizon_world::registry::BlockStateId;

    const STONE: u32 = 1;
    const ROOF: i32 = 10;

    /// A level whose player is three columns west of `(1, 0)`, its roof open over half of it.
    fn level() -> Level {
        let mut level = Level::new(&[], None);
        level.streaming.center = (-2, 0);
        for x in 16..24 {
            for z in 0..16 {
                set(&mut level, (x, ROOF, z), AIR);
            }
        }
        level.streaming.relight_edits(&mut level.world);
        level.settle();
        level
    }

    fn set(level: &mut Level, (x, y, z): (i32, i32, i32), state: u32) {
        level.world.set(x, y, z, BlockStateId(state)).unwrap();
    }

    /// The same tick closes holes, opens others and drops torches in them.
    fn tick(level: &mut Level) {
        for z in 0..16 {
            for x in 16..24 {
                set(level, (x, ROOF, z), STONE);
                set(level, (x + 8, ROOF, z), AIR);
            }
            set(level, (20, 0, z), TORCH);
        }
    }

    #[test]
    fn changes_left_for_later_frames_end_lit_as_their_blocks_say() {
        let mut level = level();
        tick(&mut level);
        level
            .streaming
            .relight_within(&mut level.world, Duration::ZERO);
        let left = level.streaming.light_backlog.positions.len();
        assert!(left > 0, "a frame with no time left lights only a slice");
        assert!(level.streaming.light_backlog.holds((1, 0)));
        while !level.streaming.light_backlog.positions.is_empty() {
            level
                .streaming
                .relight_within(&mut level.world, Duration::ZERO);
        }
        assert!(!level.streaming.light_backlog.holds((1, 0)));
        level.settle();
        level.assert_light_follows_blocks();
    }

    #[test]
    fn nearby_meshing_only_waits_for_deferred_light_that_can_reach_it() {
        // Both torches are outside the player's 3x3. Only the one at x=16
        // lights across the edge of the nearby section at (0, 0).
        for (x, source, edge) in [(16, 14, 13), (32, 0, 0)] {
            let mut level = Level::new(&[], None);
            let job = level.hand_out((2, 0));
            level.land(job);
            level.streaming.center = (-1, 0);
            level.world.dirty_sections.clear();
            set(&mut level, (8, 2, 8), STONE);
            set(&mut level, (x, 2, 8), TORCH);
            level
                .streaming
                .relight_within(&mut level.world, Duration::ZERO);
            assert_eq!(level.world.light(x, 2, 8) & 15, 0);

            let section = (0, (2 - level.world.bottom_y()) >> 4, 0);
            level
                .streaming
                .mesh_immediate(&mut level.world, 2, &[section]);
            assert_eq!(level.world.light(x, 2, 8) & 15, source);
            assert_eq!(level.world.light(15, 2, 8) & 15, edge);

            level
                .streaming
                .relight_within(&mut level.world, Duration::MAX);
            assert_eq!(level.world.light(x, 2, 8) & 15, 14);
            level.settle();
            level.assert_light_follows_blocks();
        }
    }

    #[test]
    fn a_full_light_job_landing_first_leaves_no_removed_torch_light() {
        // A torch on the west face of `(1, 0)`, lighting into `(0, 0)`.
        let torch = (16, 0, 8);
        let mut level = Level::new(&[(torch, TORCH)], None);
        level.streaming.center = (-2, 0);
        // A slice of changes nearer than the torch, so that its removal waits.
        for x in 0..SLICE as i32 {
            set(&mut level, (x % 16, 20, x / 16), STONE);
        }
        set(&mut level, torch, AIR);
        level
            .streaming
            .relight_within(&mut level.world, Duration::ZERO);
        assert!(!level.streaming.light_backlog.positions.is_empty());
        level.world.dirty_light.insert((1, 0));
        level.settle();
        level.assert_light_follows_blocks();
    }

    #[test]
    fn a_change_left_over_is_not_undone_by_the_last_light_job_in_flight() {
        // In the middle column: one beside unlit ones is lit again whatever happens.
        let torch = (8, 0, 8);
        let mut level = Level::new(&[(torch, TORCH)], None);
        level.streaming.center = (-2, 0);
        // Lit from blocks that still have the torch, and the only job in flight.
        let job = level.hand_out((0, 0));
        // Beside the player, so lit first, and too far from the job's column to race it.
        set(&mut level, (-16, 20, 8), STONE);
        set(&mut level, torch, AIR);
        level
            .streaming
            .relight_within(&mut level.world, Duration::ZERO);
        assert!(level.streaming.light_backlog.positions.contains(&torch));
        level.land(job);
        level.settle();
        level.assert_light_follows_blocks();
    }

    #[test]
    fn a_frame_the_player_edits_in_lights_everything() {
        let mut level = level();
        tick(&mut level);
        level.world.begin_player_edit();
        set(&mut level, (-30, 0, 8), TORCH);
        level.world.end_player_edit();
        level
            .streaming
            .relight_within(&mut level.world, Duration::ZERO);
        assert!(level.streaming.light_backlog.positions.is_empty());
        level.settle();
        level.assert_light_follows_blocks();
    }

    /// A column's changes stay in one slice when they fit in `SLICE_MAX`; a
    /// slice stays within the cap and ends on a column boundary, even under
    /// `SLICE` when the next column would not fit whole.
    #[test]
    fn slices_end_at_column_boundaries_within_the_cap() {
        let bounds_for = |runs: &[usize]| {
            // Sorted by ring and column, as `relight_within` leaves the positions.
            let positions: Vec<_> = runs
                .iter()
                .enumerate()
                .flat_map(|(i, &len)| (0..len).map(move |y| (i as i32 * 16 + 3, y as i32, 5)))
                .collect();
            let mut bounds = Vec::new();
            let mut start = 0;
            while start < positions.len() {
                let end = slice_end(&positions, start);
                assert!(end > start && end <= positions.len());
                bounds.push((start, end));
                start = end;
            }
            for &(start, end) in &bounds {
                assert!(end - start <= SLICE_MAX);
                if end < positions.len() && positions[end].0 >> 4 == positions[end - 1].0 >> 4 {
                    let column = positions[end].0 >> 4;
                    let run = positions.iter().filter(|p| p.0 >> 4 == column).count();
                    assert!(run > SLICE_MAX, "split a column of {run} changes at {end}");
                }
            }
            bounds
        };
        // Runs of 40, 5, 20, SLICE_MAX + 8 and 3: the 5 and 20 ride with the
        // 40; the 72-change column is the only one split, at the cap.
        assert_eq!(
            bounds_for(&[40, 5, 20, SLICE_MAX + 8, 3]),
            vec![(0, 40), (40, 65), (65, 129), (129, 140)]
        );
        // A 20-change column and a 50-change one: the second does not fit
        // after the first within the cap, so the first slice stays at the
        // boundary at 20 (under SLICE) instead of splitting the 50.
        assert_eq!(bounds_for(&[20, 50]), vec![(0, 20), (20, 70)]);
        assert_eq!(bounds_for(&[5, 5, 5, 5, 5, 5, 5]), vec![(0, 35)]);
    }

    #[test]
    fn a_frame_lights_all_the_changes_of_one_column_together() {
        // Column (0, 0) is two columns from the player: 40 changes fit in one
        // slice, so a frame with no time left lights all of them and leaves
        // the single change in (1, 0) for the next frame. A fixed slice of 32
        // would have split the column and left eight of its changes waiting.
        let mut level = Level::new(&[], None);
        level.streaming.center = (-2, 0);
        let mut column = Vec::new();
        for z in 0..8 {
            for x in 0..5 {
                let p = (x, 0, z);
                set(&mut level, p, TORCH);
                column.push(p);
            }
        }
        let next = (16, 0, 8);
        set(&mut level, next, TORCH);
        level
            .streaming
            .relight_within(&mut level.world, Duration::ZERO);
        let left = &level.streaming.light_backlog.positions;
        assert!(
            left.contains(&next),
            "the next column waits for the next frame"
        );
        assert!(
            column.iter().all(|p| !left.contains(p)),
            "the whole column was lit in one slice"
        );
        while !level.streaming.light_backlog.positions.is_empty() {
            level
                .streaming
                .relight_within(&mut level.world, Duration::ZERO);
        }
        level.settle();
        level.assert_light_follows_blocks();
    }
}
