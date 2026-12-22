//! Ordered block visits for a finite ray, as in BlockGetter.traverseBlocks.
use super::{Vec3, floor_i32};
use crate::position::BlockPos;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraversalError {
    NonFinite,
    VisitLimit,
    InvalidBounds,
}
impl fmt::Display for TraversalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "block traversal failed: {self:?}")
    }
}
impl std::error::Error for TraversalError {}

/// The cell walk shared by both traversals: vanilla's boundary stepping,
/// bit for bit (the same additions in the same order).
struct Dda {
    position: [i32; 3],
    boundary: [f64; 3],
    step: [f64; 3],
    sign: [i32; 3],
    /// The nudged origin's Y and the walk's Y delta, for the height slab's
    /// entry-plane arithmetic in [`traverse_blocks_in_height`].
    y_origin: f64,
    y_delta: f64,
}

impl Dda {
    fn new(start: Vec3, end: Vec3) -> Result<Self, TraversalError> {
        if !start.is_finite() || !end.is_finite() {
            return Err(TraversalError::NonFinite);
        }
        let finish = end.lerp(start, -1e-7);
        let origin = start.lerp(end, -1e-7);
        let delta = origin.vector_to(finish).components();
        if !origin.is_finite() || !finish.is_finite() || delta.iter().any(|v| !v.is_finite()) {
            return Err(TraversalError::NonFinite);
        }
        // One axis at a time, inlined: every blast ray builds one of these.
        #[inline(always)]
        fn axis(origin: f64, delta: f64) -> (i32, f64, f64) {
            let sign = if delta == 0.0 {
                0i32
            } else if delta > 0.0 {
                1
            } else {
                -1
            };
            let step = if sign == 0 {
                f64::MAX
            } else {
                sign as f64 / delta
            };
            let fraction = origin - crate::jmath::floor_i64(origin) as f64;
            let boundary = step * if sign > 0 { 1.0 - fraction } else { fraction };
            (sign, step, boundary)
        }
        let x = axis(origin.x, delta[0]);
        let y = axis(origin.y, delta[1]);
        let z = axis(origin.z, delta[2]);
        let position = [
            floor_i32(origin.x),
            floor_i32(origin.y),
            floor_i32(origin.z),
        ];
        let sign = [x.0, y.0, z.0];
        let step = [x.1, y.1, z.1];
        let boundary = [x.2, y.2, z.2];
        Ok(Self {
            position,
            boundary,
            step,
            sign,
            y_origin: origin.y,
            y_delta: delta[1],
        })
    }
    fn exhausted(&self) -> bool {
        !(self.boundary[0] <= 1.0 || self.boundary[1] <= 1.0 || self.boundary[2] <= 1.0)
    }
    fn advance(&mut self) {
        // Strict comparisons give Z priority on a three-way corner tie.
        let axis = if self.boundary[0] < self.boundary[1] {
            if self.boundary[0] < self.boundary[2] {
                0
            } else {
                2
            }
        } else if self.boundary[1] < self.boundary[2] {
            1
        } else {
            2
        };
        self.position[axis] = self.position[axis].wrapping_add(self.sign[axis]);
        self.boundary[axis] += self.step[axis];
    }
    fn pos(&self) -> BlockPos {
        BlockPos::new(self.position[0], self.position[1], self.position[2])
    }
}

/// Visit blocks in vanilla ray order until the visitor returns Some, or the
/// segment is exhausted. `None` corresponds to vanilla's miss callback.
///
/// Non-finite geometry and exceeding the caller's visit budget return typed
/// errors. Previously invoked callbacks are not rolled back on a budget error.
pub fn traverse_blocks<T>(
    start: Vec3,
    end: Vec3,
    max_visits: usize,
    visitor: impl FnMut(BlockPos) -> Option<T>,
) -> Result<Option<T>, TraversalError> {
    traverse_blocks_in_height(start, end, max_visits, None, visitor)
}

/// As [`traverse_blocks`], but outside `height` visit only the first cell of
/// each horizontal column. This keeps unloaded-column checks in traversal
/// order without stepping through arbitrarily long vertical spans of air.
#[inline]
pub fn traverse_blocks_in_height<T>(
    start: Vec3,
    end: Vec3,
    max_visits: usize,
    height: Option<&std::ops::Range<i32>>,
    mut visitor: impl FnMut(BlockPos) -> Option<T>,
) -> Result<Option<T>, TraversalError> {
    if !start.is_finite() || !end.is_finite() {
        return Err(TraversalError::NonFinite);
    }
    if start == end {
        return Ok(None);
    }
    let mut dda = Dda::new(start, end)?;
    let mut visited = 0;
    loop {
        if visited == max_visits {
            return Err(TraversalError::VisitLimit);
        }
        visited += 1;
        if let Some(result) = visitor(dda.pos()) {
            return Ok(Some(result));
        }
        // Outside the slab the next relevant Y plane is its entry face,
        // not the next integer. X and Z still use the original DDA.
        let mut entry = None;
        let outside = height.filter(|h| !h.contains(&dda.position[1]));
        if let Some(h) = outside {
            if dda.position[1] < h.start && dda.sign[1] > 0 {
                entry = Some(h.start);
                dda.boundary[1] = (f64::from(h.start) - dda.y_origin) / dda.y_delta;
            } else if dda.position[1] >= h.end && dda.sign[1] < 0 {
                entry = Some(h.end - 1);
                dda.boundary[1] = (f64::from(h.end) - dda.y_origin) / dda.y_delta;
            } else {
                dda.boundary[1] = f64::MAX;
            }
        }
        if dda.exhausted() {
            return Ok(None);
        }
        // Strict comparisons give Z priority on a three-way corner tie.
        let axis = if dda.boundary[0] < dda.boundary[1] {
            if dda.boundary[0] < dda.boundary[2] {
                0
            } else {
                2
            }
        } else if dda.boundary[1] < dda.boundary[2] {
            1
        } else {
            2
        };
        if axis == 1
            && let Some(y) = entry
        {
            dda.position[1] = y;
        } else {
            if axis != 1 && outside.is_some() {
                // A tie crosses Z before Y, but X after Y. On an integer
                // plane choose the cell on the appropriate side of it.
                let y = dda.y_origin + dda.y_delta * dda.boundary[axis];
                dda.position[1] =
                    if (axis == 2 && dda.sign[1] > 0) || (axis == 0 && dda.sign[1] < 0) {
                        (y.ceil() - 1.0) as i32
                    } else {
                        floor_i32(y)
                    };
            }
            dda.position[axis] = dda.position[axis].wrapping_add(dda.sign[axis]);
        }
        dda.boundary[axis] += dda.step[axis];
    }
}

/// What a [`traverse_blocks_skipping`] visitor answers for one cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TraversalStep<T> {
    /// The cell misses; walk on to the next one.
    Miss,
    /// The cell hits; the traversal returns this value.
    Hit(T),
    /// Every remaining cell of this cell's 16x16x16 section misses: step
    /// through the section without visiting its cells. The stepping itself
    /// is the identical walk (same positions, same boundary additions, same
    /// visit budget), so the result is the one [`traverse_blocks`] would
    /// give for a visitor that misses on those cells; only the calls on
    /// them are skipped.
    SkipSection,
}

/// [`traverse_blocks`] for visitors that can prove a whole section misses
/// at its first cell: identical walk and result, fewer visitor calls.
pub fn traverse_blocks_skipping<T>(
    start: Vec3,
    end: Vec3,
    max_visits: usize,
    mut visitor: impl FnMut(BlockPos) -> TraversalStep<T>,
) -> Result<Option<T>, TraversalError> {
    if !start.is_finite() || !end.is_finite() {
        return Err(TraversalError::NonFinite);
    }
    if start == end {
        return Ok(None);
    }
    let mut dda = Dda::new(start, end)?;
    let mut visited = 0;
    loop {
        if visited == max_visits {
            return Err(TraversalError::VisitLimit);
        }
        visited += 1;
        match visitor(dda.pos()) {
            TraversalStep::Hit(result) => return Ok(Some(result)),
            TraversalStep::Miss => {}
            TraversalStep::SkipSection => {
                // Step through the section (counting the cells crossed,
                // except the landing cell outside it, which the loop top
                // counts when it visits it) until the walk leaves it or
                // the segment ends, exactly as the visiting walk would.
                let lo = dda.position.map(|c| (c >> 4) << 4);
                let inside = |p: [i32; 3]| (0..3).all(|i| (p[i].wrapping_sub(lo[i]) as u32) < 16);
                while inside(dda.position) {
                    if dda.exhausted() {
                        return Ok(None);
                    }
                    if visited == max_visits {
                        return Err(TraversalError::VisitLimit);
                    }
                    dda.advance();
                    if inside(dda.position) {
                        visited += 1;
                    }
                }
                continue;
            }
        }
        if dda.exhausted() {
            return Ok(None);
        }
        dda.advance();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ray visits no cell outside the floors of its two ends moved out by 1e-3 (what a blast's ray shortcut reads
    /// instead of casting): random segments, short and long, axis-aligned and diagonal, ends on cell borders.
    #[test]
    fn a_ray_stays_within_the_floors_of_its_ends() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for k in 0..20_000 {
            let mut a = [0.0; 3];
            let mut b = [0.0; 3];
            for i in 0..3 {
                a[i] = (next() - 0.5) * 40.0;
                b[i] = a[i] + (next() - 0.5) * if k % 3 == 0 { 2.0 } else { 30.0 };
                if k % 7 == 0 {
                    a[i] = a[i].round();
                }
                if k % 11 == 0 {
                    b[i] = a[i];
                }
                if k % 13 == 0 {
                    b[i] = b[i].floor() + 0.5;
                }
            }
            let lo: [i32; 3] = std::array::from_fn(|i| (a[i].min(b[i]) - 1e-3).floor() as i32);
            let hi: [i32; 3] = std::array::from_fn(|i| (a[i].max(b[i]) + 1e-3).floor() as i32);
            let start = Vec3::new(a[0], a[1], a[2]);
            let end = Vec3::new(b[0], b[1], b[2]);
            let outside = traverse_blocks(start, end, 4096, |p| {
                let c = [p.x, p.y, p.z];
                (0..3).any(|i| c[i] < lo[i] || c[i] > hi[i]).then_some(p)
            });
            assert_eq!(outside, Ok(None), "{a:?} -> {b:?}");
        }
    }
    #[test]
    fn empty_vertical_spans_keep_column_entries_and_resume_in_height() {
        let mut cells = Vec::new();
        traverse_blocks_in_height::<()>(
            Vec3::new(0.5, 1_000_000_000.5, 0.5),
            Vec3::new(2.5, -999_999_999.5, 0.5),
            8,
            Some(&(0..2)),
            |p| {
                cells.push([p.x, p.y, p.z]);
                None
            },
        )
        .unwrap();
        assert_eq!(
            cells,
            [
                [0, 1_000_000_200, 0],
                [1, 500_000_000, 0],
                [1, 1, 0],
                [1, 0, 0],
                [1, -1, 0],
                [2, -500_000_000, 0],
            ]
        );
    }

    #[test]
    fn corner_order_and_early_exit() {
        let mut visited = Vec::new();
        assert_eq!(
            traverse_blocks::<()>(
                Vec3::new(0.5, 0.5, 0.5),
                Vec3::new(1.5, 1.5, 1.5),
                10,
                |pos| {
                    visited.push(pos);
                    None
                }
            ),
            Ok(None)
        );
        assert_eq!(
            visited,
            vec![
                BlockPos::new(0, 0, 0),
                BlockPos::new(0, 0, 1),
                BlockPos::new(0, 1, 1),
                BlockPos::new(1, 1, 1)
            ]
        );
        let result = traverse_blocks(
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::new(1.5, 1.5, 1.5),
            10,
            |pos| (pos.z == 1).then_some(pos),
        );
        assert_eq!(result, Ok(Some(BlockPos::new(0, 0, 1))));
    }
    /// The section-skipping walk returns exactly what the visiting walk
    /// returns (hit cell, miss and visit-budget errors alike) for a visitor
    /// that skips only sections it can prove miss-only: stepping through a
    /// section without visiting is the same walk with the calls omitted.
    #[test]
    fn skipping_matches_visiting_on_random_segments() {
        fn solid(p: BlockPos) -> bool {
            let mut h = (p.x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (p.y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
                ^ (p.z as u64).wrapping_mul(0x1656_667B_19E3_7793);
            h ^= h >> 29;
            h.is_multiple_of(7)
        }
        fn section_clear(p: BlockPos) -> bool {
            let lo = [p.x >> 4 << 4, p.y >> 4 << 4, p.z >> 4 << 4];
            (0..16).all(|dx| {
                (0..16).all(|dy| {
                    (0..16).all(|dz| !solid(BlockPos::new(lo[0] + dx, lo[1] + dy, lo[2] + dz)))
                })
            })
        }
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for k in 0..4000 {
            let mut a = [0.0; 3];
            let mut b = [0.0; 3];
            for i in 0..3 {
                a[i] = (next() - 0.5) * 80.0;
                b[i] = a[i] + (next() - 0.5) * if k % 3 == 0 { 2.0 } else { 50.0 };
                if k % 7 == 0 {
                    a[i] = a[i].round();
                }
                if k % 11 == 0 {
                    b[i] = a[i];
                }
                if k % 13 == 0 {
                    b[i] = b[i].floor() + 0.5;
                }
            }
            let start = Vec3::new(a[0], a[1], a[2]);
            let end = Vec3::new(b[0], b[1], b[2]);
            let budgets = [4096usize, 0, 1, 3, 17];
            for &budget in &budgets {
                let plain = traverse_blocks(start, end, budget, |p| solid(p).then_some(p));
                let skipping = traverse_blocks_skipping(start, end, budget, |p| {
                    if section_clear(p) {
                        TraversalStep::SkipSection
                    } else if solid(p) {
                        TraversalStep::Hit(p)
                    } else {
                        TraversalStep::Miss
                    }
                });
                assert_eq!(plain, skipping, "{start:?} -> {end:?} budget {budget}");
            }
        }
        // Zero-length and non-finite segments agree too.
        assert_eq!(
            traverse_blocks::<BlockPos>(Vec3::ZERO, Vec3::ZERO, 0, |_| panic!("no visits")),
            traverse_blocks_skipping(Vec3::ZERO, Vec3::ZERO, 0, |_| panic!("no visits"))
        );
        assert_eq!(
            traverse_blocks::<BlockPos>(Vec3::ZERO, Vec3::new(f64::NAN, 0.0, 0.0), 4, |_| {
                panic!("no visits")
            }),
            traverse_blocks_skipping(Vec3::ZERO, Vec3::new(f64::NAN, 0.0, 0.0), 4, |_| {
                panic!("no visits")
            })
        );
    }
    #[test]
    fn miss_zero_identity_and_budget_errors() {
        let mut count = 0;
        assert_eq!(
            traverse_blocks::<()>(Vec3::ZERO, Vec3::ZERO, 0, |_| panic!(
                "no visits for equal endpoints"
            )),
            Ok(None)
        );
        assert_eq!(
            traverse_blocks::<()>(Vec3::new(-0.0, 0.0, 0.0), Vec3::ZERO, 10, |_| {
                count += 1;
                None
            }),
            Ok(None)
        );
        assert_eq!(count, 4);
        assert_eq!(
            traverse_blocks::<()>(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0), 1, |_| None),
            Err(TraversalError::VisitLimit)
        );
        assert_eq!(
            traverse_blocks::<()>(Vec3::ZERO, Vec3::new(f64::NAN, 1.0, 1.0), 1, |_| None),
            Err(TraversalError::NonFinite)
        );
    }
}
