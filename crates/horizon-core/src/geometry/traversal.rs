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
    let finish = end.lerp(start, -1e-7);
    let origin = start.lerp(end, -1e-7);
    let delta = origin.vector_to(finish).components();
    if !origin.is_finite() || !finish.is_finite() || delta.iter().any(|v| !v.is_finite()) {
        return Err(TraversalError::NonFinite);
    }
    let mut position = origin.components().map(floor_i32);
    let sign = delta.map(|v| {
        if v == 0.0 {
            0i32
        } else if v > 0.0 {
            1
        } else {
            -1
        }
    });
    let step = std::array::from_fn::<_, 3, _>(|i| {
        if sign[i] == 0 {
            f64::MAX
        } else {
            sign[i] as f64 / delta[i]
        }
    });
    let mut boundary = std::array::from_fn::<_, 3, _>(|i| {
        let value = origin.components()[i];
        let fraction = value - crate::jmath::floor_i64(value) as f64;
        step[i]
            * if sign[i] > 0 {
                1.0 - fraction
            } else {
                fraction
            }
    });
    let mut visited = 0;
    loop {
        if visited == max_visits {
            return Err(TraversalError::VisitLimit);
        }
        visited += 1;
        if let Some(result) = visitor(BlockPos::new(position[0], position[1], position[2])) {
            return Ok(Some(result));
        }
        // Outside the slab the next relevant Y plane is its entry face,
        // not the next integer. X and Z still use the original DDA.
        let mut entry = None;
        let outside = height.filter(|h| !h.contains(&position[1]));
        if let Some(h) = outside {
            if position[1] < h.start && sign[1] > 0 {
                entry = Some(h.start);
                boundary[1] = (f64::from(h.start) - origin.y) / delta[1];
            } else if position[1] >= h.end && sign[1] < 0 {
                entry = Some(h.end - 1);
                boundary[1] = (f64::from(h.end) - origin.y) / delta[1];
            } else {
                boundary[1] = f64::MAX;
            }
        }
        if !(boundary[0] <= 1.0 || boundary[1] <= 1.0 || boundary[2] <= 1.0) {
            return Ok(None);
        }
        // Strict comparisons give Z priority on a three-way corner tie.
        let axis = if boundary[0] < boundary[1] {
            if boundary[0] < boundary[2] { 0 } else { 2 }
        } else if boundary[1] < boundary[2] {
            1
        } else {
            2
        };
        if axis == 1
            && let Some(y) = entry
        {
            position[1] = y;
        } else {
            if axis != 1 && outside.is_some() {
                // A tie crosses Z before Y, but X after Y. On an integer
                // plane choose the cell on the appropriate side of it.
                let y = origin.y + delta[1] * boundary[axis];
                position[1] = if (axis == 2 && sign[1] > 0) || (axis == 0 && sign[1] < 0) {
                    (y.ceil() - 1.0) as i32
                } else {
                    floor_i32(y)
                };
            }
            position[axis] = position[axis].wrapping_add(sign[axis]);
        }
        boundary[axis] += step[axis];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ray visits no cell outside the floors of its two ends grown by one (what a blast's ray shortcut reads
    /// instead of casting): random segments, short and long, axis-aligned and diagonal, ends on cell borders.
    #[test]
    fn a_ray_stays_within_the_floors_of_its_ends_and_one_more() {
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
            let lo: [i32; 3] = std::array::from_fn(|i| a[i].min(b[i]).floor() as i32 - 1);
            let hi: [i32; 3] = std::array::from_fn(|i| a[i].max(b[i]).floor() as i32 + 1);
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
