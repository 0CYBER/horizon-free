//! Conservative coverage of the minecart collision grid.

/// Round a padded box out to inclusive coarse-cell bounds. A box that cannot
/// be indexed safely must fall back to the full cart walk, never an empty hit.
pub fn bounds(
    lo: [f64; 3],
    hi: [f64; 3],
    side: f64,
    max_span: i64,
) -> Option<([i32; 3], [i32; 3])> {
    if !lo.iter().chain(&hi).all(|v| v.is_finite()) {
        return None;
    }
    let cell = |v: f64| (v / side).floor().clamp(-1.0e9, 1.0e9) as i32;
    let (a, b) = (lo.map(cell), hi.map(cell));
    let wide = (0..3).any(|k| i64::from(b[k]) - i64::from(a[k]) >= max_span);
    (!wide).then_some((a, b))
}

/// Insertion and lookup visit the same cells, including the upper boundary.
pub fn covered(lo: [i32; 3], hi: [i32; 3]) -> impl Iterator<Item = [i32; 3]> {
    (lo[0]..=hi[0]).flat_map(move |x| {
        (lo[1]..=hi[1]).flat_map(move |y| (lo[2]..=hi[2]).map(move |z| [x, y, z]))
    })
}
