//! A mesh's solid quads sorted by the side they face, so that the renderer
//! can leave out the quads turned away from the eye before the GPU shades
//! their vertices.
//!
//! A quad in the plane `x = p` whose corners go counter-clockwise seen from
//! +X faces +X. From an eye at `x < p` it is seen from behind, and at
//! `x = p` edge on; the solid pipeline culls back faces, so it draws nothing
//! from there. A bucket of such quads draws nothing at all while the eye is
//! at or below the lowest of their planes, and likewise for the other five
//! axis directions. The seventh bucket holds every other quad (sloped,
//! rotated, degenerate, or whose two triangles wind opposite ways): it is
//! drawn from everywhere.
//!
//! The buckets lie one after another in the mesh, in an order chosen so that
//! the buckets an eye can see are usually one or two runs of quads: one draw
//! each. Axis-facing buckets (both opaque and cutout) are ordered from the
//! outside toward the section interior by canonical plane, then by 2D Morton
//! block-cell order within each plane so 64-quad meshlets form compact spatial
//! tiles while coplanar overlapping quads (including those crossing cell
//! boundaries or using signed zero planes) keep their model order so overlays
//! still draw over their base. The other bucket is ordered by 3D Morton
//! block-cell order with the same overlap preservation.
//!
//! The opaque quads (`OPAQUE_LAYER`) and the cutout ones of each bucket are
//! apart, so that each of Metal's two solid passes draws only its own quads
//! (`Part`). Where the renderer draws them in two passes (`group_parts`), all
//! the opaque buckets come first, then all the cutout ones, so each part is
//! one or two runs; elsewhere each bucket holds its opaque quads, then its
//! cutout ones, so one pass over all of them draws the runs it drew before.
use std::sync::atomic::{AtomicBool, Ordering};

use super::{OPAQUE_LAYER, QuadLook, TerrainSource, TerrainVertex, packed};

/// The buckets in mesh order: +X, +Z, other, +Y, -Z, -X, -Y. Seen from
/// above (+Y, the commonest case), each pair of horizontal sides with a
/// common corner is then one run, or two.
const BUCKETS: [Bucket; 7] = [
    Bucket::Side(0, true),
    Bucket::Side(2, true),
    Bucket::Other,
    Bucket::Side(1, true),
    Bucket::Side(2, false),
    Bucket::Side(0, false),
    Bucket::Side(1, false),
];
const OTHER: usize = 2;
/// How far, in blocks, the eye must be behind a bucket's planes before the
/// bucket is left out. The renderer computes both the eye and the section
/// origins in `f32`, with errors far below this.
const MARGIN: f32 = 1.0 / 16.0;

#[derive(Clone, Copy)]
enum Bucket {
    /// Quads in a plane across `axis` facing its positive (`true`) or
    /// negative direction.
    Side(usize, bool),
    Other,
}

/// Whether meshes sorted from now on put every bucket's opaque quads before
/// any cutout ones: set by the renderer when it draws them in two passes.
static GROUPED: AtomicBool = AtomicBool::new(false);

/// Sorts later meshes for two solid passes (`true`) or one.
pub fn group_parts(on: bool) {
    GROUPED.store(on, Ordering::Relaxed);
}

/// The bucket and whether it holds cutout quads of the `n`th part of a
/// mesh, in mesh order.
fn slot(grouped: bool, n: usize) -> (usize, bool) {
    if grouped {
        (n % 7, n >= 7)
    } else {
        (n / 2, n % 2 == 1)
    }
}

/// Where each part of each bucket of a mesh's solid quads ends, and the
/// planes that tell whether a bucket can face the eye.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sides {
    /// The solid quads up to the end of each part of each bucket, in mesh
    /// order (`slot`).
    ends: [u32; 14],
    /// Whether all the opaque parts come first (`group_parts`).
    grouped: bool,
    /// Whether opaque and cutout quads are apart; else either part is every
    /// quad.
    split: bool,
    /// Per bucket facing a positive direction, its lowest plane; facing a
    /// negative one, its highest (unused for the other bucket).
    planes: [f32; 7],
}

impl Sides {
    /// `quads` solid quads in one bucket drawn from everywhere: for meshes
    /// that were not sorted.
    pub fn unsorted(quads: u32) -> Self {
        let mut ends = [0; 14];
        ends[OTHER * 2..].fill(quads);
        Self {
            ends,
            grouped: false,
            split: false,
            planes: [0.0; 7],
        }
    }

    /// A sort with these parts' `ends` and `planes`, for tests.
    #[cfg(test)]
    pub(crate) fn from_parts(
        ends: [u32; 14],
        grouped: bool,
        split: bool,
        planes: [f32; 7],
    ) -> Self {
        Self {
            ends,
            grouped,
            split,
            planes,
        }
    }

    /// The number of solid quads the buckets hold.
    pub fn quads(&self) -> u32 {
        self.ends[13]
    }

    /// Whether this sort grouped all opaque quads before cutout quads.
    pub fn is_grouped(&self) -> bool {
        self.grouped
    }

    /// Whether opaque and cutout quads were placed in separate parts.
    pub fn is_split(&self) -> bool {
        self.split
    }

    /// Where the `n`th part ends (0..14).
    pub fn part_end(&self, n: usize) -> u32 {
        self.ends[n]
    }

    /// The plane threshold for bucket `b` (0..7).
    pub fn bucket_plane(&self, b: usize) -> f32 {
        self.planes[b]
    }

    /// Calls `draw(first, count)` for each run of quads an eye at `eye`
    /// (relative to the mesh's origin) can see the front of, nearest the
    /// start first. Empty buckets do not break a run.
    pub fn visible(&self, eye: [f32; 3], draw: impl FnMut(u32, u32)) {
        self.visible_from(eye, eye[1], Part::All, draw);
    }

    /// `visible` for every eye from `eye` straight down to the height `low`: the camera and
    /// its water mirror's eye below the plane, which differ only in y. Only the quads of
    /// `part`, but every quad of a mesh whose parts are not split.
    #[inline]
    pub fn visible_from(
        &self,
        eye: [f32; 3],
        low: f32,
        part: Part,
        mut draw: impl FnMut(u32, u32),
    ) {
        // BUCKETS order: 0:+X, 1:+Z, 2:Other, 3:+Y, 4:-Z, 5:-X, 6:-Y.
        let seen_mask: u8 = u8::from(eye[0] > self.planes[0] - MARGIN)
            | (u8::from(eye[2] > self.planes[1] - MARGIN) << 1)
            | (1u8 << 2)
            | (u8::from(eye[1] > self.planes[3] - MARGIN) << 3)
            | (u8::from(eye[2] < self.planes[4] + MARGIN) << 4)
            | (u8::from(eye[0] < self.planes[5] + MARGIN) << 5)
            | (u8::from(low < self.planes[6] + MARGIN) << 6);

        if !self.grouped && (matches!(part, Part::All) || !self.split) {
            let e = &self.ends;
            let bounds = [0, e[1], e[3], e[5], e[7], e[9], e[11], e[13]];
            // An empty bucket breaks no run, seen or not.
            let mut kept = u32::from(seen_mask);
            for b in 0..7 {
                kept |= u32::from(bounds[b] == bounds[b + 1]) << b;
            }
            // Straight from one run to the next: which buckets are seen changes from section
            // to section, so a branch for each of the seven is often mispredicted.
            while kept != 0 {
                let first = kept.trailing_zeros();
                let end = first + (kept >> first).trailing_ones();
                kept &= u32::MAX << end;
                // `& 7` changes nothing (`end` is at most 7) but spares the bounds checks.
                let (start, stop) = (bounds[first as usize & 7], bounds[end as usize & 7]);
                // A run of empty buckets alone holds no quads.
                if stop > start {
                    draw(start, stop - start);
                }
            }
            return;
        }
        self.runs_mask(seen_mask, part, draw);
    }

    /// For GPU culling's copy of `visible_from` with every part (`gfx::gpu_culling`),
    /// which then only compares: where each bucket of a mesh sorted for one pass ends,
    /// in `BUCKETS` order, and what `visible_from` compares the eye with for each. That
    /// is the lowest plane less `MARGIN` for a bucket facing a positive direction, the
    /// highest plus `MARGIN` for one facing a negative direction, and 0 for the other
    /// bucket, which it never compares. `None` for a mesh sorted for two passes
    /// (`group_parts`), whose buckets lie in two stretches each.
    pub fn thresholds(&self) -> Option<([u32; 7], [f32; 7])> {
        if self.grouped {
            return None;
        }
        let t: [f32; 7] = std::array::from_fn(|i| match BUCKETS[i] {
            Bucket::Side(_, true) => self.planes[i] - MARGIN,
            Bucket::Side(_, false) => self.planes[i] + MARGIN,
            Bucket::Other => 0.0,
        });
        // A bucket's cutout quads end it (`slot`).
        Some((std::array::from_fn(|b| self.ends[b * 2 + 1]), t))
    }

    /// The runs of `part`'s quads facing every way.
    #[inline]
    pub fn every(&self, part: Part, mut draw: impl FnMut(u32, u32)) {
        if !self.grouped && (matches!(part, Part::All) || !self.split) {
            let total = self.ends[13];
            if total > 0 {
                draw(0, total);
            }
            return;
        }
        self.runs_mask(0x7f, part, draw);
    }

    /// Calls `draw` for each run of `part`'s quads in the buckets `seen_mask` keeps.
    fn runs_mask(&self, seen_mask: u8, part: Part, mut draw: impl FnMut(u32, u32)) {
        let mut start = 0;
        let mut run: Option<u32> = None;
        for (n, &end) in self.ends.iter().enumerate() {
            if end == start {
                continue;
            }
            let (bucket, cutout) = slot(self.grouped, n);
            let wanted = match part {
                Part::All => true,
                _ if !self.split => true,
                Part::Opaque => !cutout,
                Part::Cutout => cutout,
            };
            match (wanted && (seen_mask & (1u8 << bucket)) != 0, run) {
                (true, None) => run = Some(start),
                (false, Some(first)) => {
                    draw(first, start - first);
                    run = None;
                }
                _ => {}
            }
            start = end;
        }
        if let Some(first) = run {
            draw(first, start - first);
        }
    }
}

/// The quads `Sides::visible_from` draws: all of them, or those of one of
/// Metal's two solid passes (terrain.wgsl's `opaque_quad`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    All,
    Opaque,
    Cutout,
}

const SIDE_BUCKET: [[usize; 2]; 3] = [[5, 0], [6, 3], [4, 1]];

/// The bucket of a quad: the axis plane it lies in and the side its
/// triangles (corners 0, 1, 2 and 0, 2, 3, as the renderer draws them) face.
#[inline]
fn bucket(quad: &[TerrainVertex; 4]) -> usize {
    let p0 = quad[0].pos;
    let p1 = quad[1].pos;
    let p2 = quad[2].pos;
    let p3 = quad[3].pos;
    for axis in 0..3 {
        let c = p0[axis];
        if p1[axis] != c || p2[axis] != c || p3[axis] != c {
            continue;
        }
        // The normal's component along `axis`, twice each triangle's area.
        let (u, w) = match axis {
            0 => (1, 2),
            1 => (2, 0),
            _ => (0, 1),
        };
        let du1 = p1[u] - p0[u];
        let dw1 = p1[w] - p0[w];
        let du2 = p2[u] - p0[u];
        let dw2 = p2[w] - p0[w];
        let du3 = p3[u] - p0[u];
        let dw3 = p3[w] - p0[w];
        let first = du1 * dw2 - dw1 * du2;
        let second = du2 * dw3 - dw2 * du3;
        let positive = first >= 0.0 && second >= 0.0;
        let negative = first <= 0.0 && second <= 0.0;
        if positive == negative {
            // Opposite windings, or no area at all.
            return OTHER;
        }
        return SIDE_BUCKET[axis][usize::from(positive)];
    }
    OTHER
}

/// Reorders `solid`'s quads by bucket, opaque ones first in each. Axis-facing
/// buckets are ordered outside-in by canonical plane and 2D Morton block-cell
/// order, and the `OTHER` bucket by 3D Morton block-cell order; coplanar quads
/// whose footprints can overlap (within one cell, across cell boundaries, or
/// across signed-zero planes) share a spatial key so their original index
/// preserves model draw order.
#[cfg(test)]
fn sort(solid: &mut [TerrainVertex]) -> Sides {
    sort_tinted(solid, &mut Vec::new())
}

/// `sort`, moving each quad's tint in `tints` (one per quad, or none) with it.
#[cfg(test)]
pub fn sort_tinted(solid: &mut [TerrainVertex], tints: &mut [u32]) -> Sides {
    sort_sourced(
        solid,
        tints,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
    )
}

/// `sort`, moving each quad's tint, source, look and greedy dimensions with it.
pub(super) fn sort_sourced(
    solid: &mut [TerrainVertex],
    tints: &mut [u32],
    sources: &mut Vec<TerrainSource>,
    looks: &mut Vec<QuadLook>,
    greedy: &mut Vec<[u8; 2]>,
) -> Sides {
    if !sources.is_empty() {
        sources.resize(solid.len() / 4, TerrainSource::default());
    }
    if !looks.is_empty() {
        looks.resize(solid.len() / 4, QuadLook::default());
    }
    if !greedy.is_empty() {
        greedy.resize(solid.len() / 4, [1, 1]);
    }
    let grouped = GROUPED.load(Ordering::Relaxed);
    SORT_SCRATCH.with_borrow_mut(|scratch| {
        sort_with_compact_limit(
            solid,
            tints,
            sources,
            looks,
            greedy,
            grouped,
            scratch,
            MAX_COMPACT_QUADS,
        )
    })
}

/// `sort`, with all the opaque parts first when `grouped`.
#[cfg(test)]
pub(super) fn sort_parts(solid: &mut [TerrainVertex], grouped: bool) -> Sides {
    SORT_SCRATCH.with_borrow_mut(|scratch| {
        sort_with(
            solid,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
            grouped,
            scratch,
        )
    })
}

/// `sort`'s buffers, kept by each meshing thread so sorting a mesh allocates
/// nothing: each quad's part, its sort key, and the order the quads end in,
/// which `sort_with_compact_limit` then applies to the mesh's own buffers in
/// place, so no second copy of the quads is retained here.
#[derive(Default)]
struct SortScratch {
    slots: Vec<u8>,
    /// Each quad's single-cell Morton key (2D for axis buckets, 3D for `Other`),
    /// computed in `sort_with`'s first loop where `bucket` already loaded the
    /// positions, so the scatter loop reuses it instead of recomputing bounds.
    /// `256` (axis) / `4096` (`Other`) marks a quad crossing a cell boundary.
    /// For an axis key, the bits above the low nine hold the integer plane bin.
    morton_keys: Vec<u16>,
    order: Vec<u32>,
    keys: Vec<u64>,
    crosser_keys: Vec<u64>,
    uf3d: Vec<u16>,
}
thread_local! {
    static SORT_SCRATCH: std::cell::RefCell<SortScratch> = Default::default();
}

/// `f32::total_cmp`'s order as an unsigned integer's.
fn total_order_key(v: f32) -> u32 {
    let bits = v.to_bits() as i32;
    (bits ^ (((bits >> 31) as u32) >> 1) as i32) as u32 ^ 0x8000_0000
}

/// Canonicalizes `-0.0` to `+0.0` so coplanar signed-zero quads share one geometric plane.
#[inline]
fn canonical_plane(p: f32) -> f32 {
    if p == 0.0 { 0.0 } else { p }
}

/// Exact integer plane in `0..=16`, after canonicalizing `-0.0` to `+0.0`.
#[inline]
fn integer_plane(p: f32) -> Option<usize> {
    let p = canonical_plane(p);
    if (0.0..=16.0).contains(&p) {
        let i = p as u8;
        if f32::from(i) == p {
            return Some(usize::from(i));
        }
    }
    None
}

#[inline]
fn spread_4_to_8(x: u8) -> u8 {
    let mut x = x & 0x0F;
    x = (x | (x << 2)) & 0x33;
    (x | (x << 1)) & 0x55
}

/// Interleaves the low 4 bits of `u` and `v` into an 8-bit 2D Morton code.
#[inline]
fn morton2d(u: u8, v: u8) -> u8 {
    spread_4_to_8(u) | (spread_4_to_8(v) << 1)
}

#[inline]
fn spread_4_to_12(x: u8) -> u16 {
    let mut x = u16::from(x & 0x0F);
    x = (x | (x << 4)) & 0x00C3;
    (x | (x << 2)) & 0x0249
}

/// Interleaves the low 4 bits of `x`, `y`, and `z` into a 12-bit 3D Morton code.
#[inline]
fn morton3d(x: u8, y: u8, z: u8) -> u16 {
    spread_4_to_12(x) | (spread_4_to_12(y) << 1) | (spread_4_to_12(z) << 2)
}

#[inline]
fn plane_axes(axis: usize) -> (usize, usize) {
    match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    }
}

/// Finite `[min, max]` coordinate span of `quad` along `axis`, or `None` if any vertex
/// coordinate is non-finite (or their sum overflows).
#[inline]
fn axis_bounds(quad: &[TerrainVertex; 4], axis: usize) -> Option<(f32, f32)> {
    let a = quad[0].pos[axis];
    let b = quad[1].pos[axis];
    let c = quad[2].pos[axis];
    let d = quad[3].pos[axis];
    if !((a + b) + (c + d)).is_finite() {
        return None;
    }
    let lo = a.min(b).min(c.min(d));
    let hi = a.max(b).max(c.max(d));
    Some((lo, hi))
}

/// Section-local block cell `0..=15` along `axis` when `quad` fits completely inside a
/// single unit cell `[cell, cell + 1]` within `[0, 16]`. Returns `None` if `quad` crosses
/// an integer cell boundary, extends outside `[0, 16]`, or has non-finite coordinates.
#[inline]
fn single_cell_coord(quad: &[TerrainVertex; 4], axis: usize) -> Option<u8> {
    let (lo, hi) = axis_bounds(quad, axis)?;
    if lo >= 0.0 && hi <= 16.0 {
        let cell = (lo as u8).min(15);
        if hi <= f32::from(cell + 1) {
            return Some(cell);
        }
    }
    None
}

/// 2D Morton key when `quad` lies within a single `[0, 16)` block cell on `axis`'s plane.
#[inline]
fn single_cell_morton2d(quad: &[TerrainVertex; 4], axis: usize) -> Option<u8> {
    let (u, v) = plane_axes(axis);
    Some(morton2d(
        single_cell_coord(quad, u)?,
        single_cell_coord(quad, v)?,
    ))
}

/// 3D Morton key when `quad` lies within a single `[0, 16)` block cell in all three axes.
#[inline]
fn single_cell_morton3d(quad: &[TerrainVertex; 4]) -> Option<u16> {
    Some(morton3d(
        single_cell_coord(quad, 0)?,
        single_cell_coord(quad, 1)?,
        single_cell_coord(quad, 2)?,
    ))
}

/// Integer cell coverage of a quad along one axis relative to `[0, 16]`.
#[derive(Clone, Copy)]
enum AxisSpan {
    /// Non-empty integer cell range `lo..=hi` inside `0..=15`, plus whether the quad
    /// also extends outside `[0.0, 16.0]`.
    Cells {
        lo: u8,
        hi: u8,
        touches_outside: bool,
    },
    /// Completely outside `[0.0, 16.0]` (no interior overlap with `[0, 16]`).
    OutsideOnly,
    /// Non-finite coordinates: conservatively overlaps everything.
    Unbounded,
}

#[inline]
fn axis_span(quad: &[TerrainVertex; 4], axis: usize) -> AxisSpan {
    let Some((lo, hi)) = axis_bounds(quad, axis) else {
        return AxisSpan::Unbounded;
    };
    if (lo < 0.0 && hi <= 0.0) || (lo >= 16.0 && hi > 16.0) {
        return AxisSpan::OutsideOnly;
    }
    let touches_outside = lo < 0.0 || hi > 16.0;
    let clamped_lo = lo.max(0.0);
    let clamped_hi = hi.min(16.0);
    let cell_lo = (clamped_lo as u8).min(15);
    let hi_int = clamped_hi as u8;
    let ceil_hi = hi_int + u8::from(f32::from(hi_int) < clamped_hi);
    let cell_hi = ceil_hi.saturating_sub(1).clamp(cell_lo, 15);
    AxisSpan::Cells {
        lo: cell_lo,
        hi: cell_hi,
        touches_outside,
    }
}

const OUTSIDE_2D: u16 = 256;
const OUTSIDE_3D: u16 = 4096;
const BIN_SHIFT: u32 = 9;
const CELL_MASK: u16 = (1 << BIN_SHIFT) - 1;
/// Maximum quad count whose zero-based indices (`0..=(1 << 24) - 1`) fit in the
/// 24-bit index field of the compact packed-key fast path.
const MAX_COMPACT_QUADS: usize = 1 << 24;
const COMPACT_IDX_MASK: u32 = 0x00FF_FFFF;
const COMPACT_IDX_MASK_U64: u64 = 0x00FF_FFFF;
const COMPACT_PLANE_AND_IDX_MASK: u64 = 0xFFFF_FFFF_00FF_FFFF;

#[inline]
fn uf_find(parent: &mut [u16], mut x: u16) -> u16 {
    let mut root = x;
    while parent[usize::from(root)] != root {
        root = parent[usize::from(root)];
    }
    while parent[usize::from(x)] != root {
        let next = parent[usize::from(x)];
        parent[usize::from(x)] = root;
        x = next;
    }
    root
}

#[inline]
fn uf_union(parent: &mut [u16], a: u16, b: u16) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    match ra.cmp(&rb) {
        std::cmp::Ordering::Less => parent[usize::from(rb)] = ra,
        std::cmp::Ordering::Greater => parent[usize::from(ra)] = rb,
        std::cmp::Ordering::Equal => {}
    }
}

/// Unions every cell touched by `quad` along `(u_axis, v_axis)` into `uf`, returning `false` if `quad`
/// has non-finite coordinates along either plane axis (conservatively overlapping everything).
#[inline]
fn union_plane_quad(
    uf: &mut [u16; 257],
    quad: &[TerrainVertex; 4],
    u_axis: usize,
    v_axis: usize,
) -> bool {
    match (axis_span(quad, u_axis), axis_span(quad, v_axis)) {
        (AxisSpan::Unbounded, _) | (_, AxisSpan::Unbounded) => return false,
        (AxisSpan::OutsideOnly, _) | (_, AxisSpan::OutsideOnly) => {}
        (
            AxisSpan::Cells {
                lo: u0,
                hi: u1,
                touches_outside: u_out,
            },
            AxisSpan::Cells {
                lo: v0,
                hi: v1,
                touches_outside: v_out,
            },
        ) => {
            let touches_outside = u_out || v_out;
            if u0 != u1 || v0 != v1 || touches_outside {
                let rep = if touches_outside {
                    OUTSIDE_2D
                } else {
                    u16::from(morton2d(u0, v0))
                };
                for v in v0..=v1 {
                    for u in u0..=u1 {
                        uf_union(uf, rep, u16::from(morton2d(u, v)));
                    }
                }
            }
        }
    }
    true
}

#[inline]
fn plane_quad_node(quad: &[TerrainVertex; 4], u_axis: usize, v_axis: usize) -> u16 {
    match (axis_span(quad, u_axis), axis_span(quad, v_axis)) {
        (AxisSpan::OutsideOnly, _) | (_, AxisSpan::OutsideOnly) => OUTSIDE_2D,
        (AxisSpan::Cells { lo: u0, .. }, AxisSpan::Cells { lo: v0, .. }) => {
            u16::from(morton2d(u0, v0))
        }
        (AxisSpan::Unbounded, _) | (_, AxisSpan::Unbounded) => unreachable!(),
    }
}

/// Unions every 3D cell touched by `quad` into `uf`, returning `false` if `quad` has non-finite
/// coordinates along any axis (conservatively overlapping everything).
#[inline]
fn union_other_quad(uf: &mut [u16], quad: &[TerrainVertex; 4]) -> bool {
    match (axis_span(quad, 0), axis_span(quad, 1), axis_span(quad, 2)) {
        (AxisSpan::Unbounded, _, _) | (_, AxisSpan::Unbounded, _) | (_, _, AxisSpan::Unbounded) => {
            return false;
        }
        (AxisSpan::OutsideOnly, _, _)
        | (_, AxisSpan::OutsideOnly, _)
        | (_, _, AxisSpan::OutsideOnly) => {}
        (
            AxisSpan::Cells {
                lo: x0,
                hi: x1,
                touches_outside: x_out,
            },
            AxisSpan::Cells {
                lo: y0,
                hi: y1,
                touches_outside: y_out,
            },
            AxisSpan::Cells {
                lo: z0,
                hi: z1,
                touches_outside: z_out,
            },
        ) => {
            let touches_outside = x_out || y_out || z_out;
            if x0 != x1 || y0 != y1 || z0 != z1 || touches_outside {
                let rep = if touches_outside {
                    OUTSIDE_3D
                } else {
                    morton3d(x0, y0, z0)
                };
                for z in z0..=z1 {
                    for y in y0..=y1 {
                        for x in x0..=x1 {
                            uf_union(uf, rep, morton3d(x, y, z));
                        }
                    }
                }
            }
        }
    }
    true
}

#[inline]
fn other_quad_node(quad: &[TerrainVertex; 4]) -> u16 {
    match (axis_span(quad, 0), axis_span(quad, 1), axis_span(quad, 2)) {
        (AxisSpan::OutsideOnly, _, _)
        | (_, AxisSpan::OutsideOnly, _)
        | (_, _, AxisSpan::OutsideOnly) => OUTSIDE_3D,
        (
            AxisSpan::Cells { lo: x0, .. },
            AxisSpan::Cells { lo: y0, .. },
            AxisSpan::Cells { lo: z0, .. },
        ) => morton3d(x0, y0, z0),
        _ => unreachable!(),
    }
}

/// Sorts a single axis-aligned plane slice (currently in emission order with quad indices in the
/// low 24 bits) by connected-component 2D Morton key, preserving exact emission order among any
/// coplanar quads whose 2D footprints can overlap across cell boundaries while keeping 2D Morton
/// clustering for independent single-cell quads on the same plane.
fn sort_plane_with_crossers(
    quads: &[[TerrainVertex; 4]],
    axis: usize,
    slice: &mut [u32],
    crosser_keys: &mut Vec<u64>,
) {
    let (u_axis, v_axis) = plane_axes(axis);
    let mut uf: [u16; 257] = std::array::from_fn(|k| k as u16);
    let mut unbounded = false;

    for &entry in slice.iter() {
        let quad = &quads[(entry & COMPACT_IDX_MASK) as usize];
        if !union_plane_quad(&mut uf, quad, u_axis, v_axis) {
            unbounded = true;
            break;
        }
    }
    if unbounded {
        for entry in slice.iter_mut() {
            *entry &= COMPACT_IDX_MASK;
        }
        return;
    }

    crosser_keys.clear();
    crosser_keys.reserve(slice.len());
    for &entry in slice.iter() {
        let idx = entry & COMPACT_IDX_MASK;
        let node = plane_quad_node(&quads[idx as usize], u_axis, v_axis);
        let key = uf_find(&mut uf, node);
        crosser_keys.push((u64::from(key) << 24) | u64::from(idx));
    }
    crosser_keys.sort_unstable();
    for (dst, &k) in slice.iter_mut().zip(crosser_keys.iter()) {
        *dst = (k & COMPACT_IDX_MASK_U64) as u32;
    }
}

/// Sorts an `OTHER` part (whose `part_keys` are currently in emission order with quad indices in
/// the low 24 bits) by connected-component 3D Morton key, preserving exact emission order among
/// quads whose 3D footprints can overlap across cell boundaries while keeping 3D Morton clustering
/// for independent single-cell quads.
fn sort_other_with_crossers(
    quads: &[[TerrainVertex; 4]],
    part_keys: &mut [u64],
    part_order: &mut [u32],
    uf: &mut Vec<u16>,
) {
    uf.clear();
    uf.extend(0..=OUTSIDE_3D);

    for &k in part_keys.iter() {
        let quad = &quads[(k & COMPACT_IDX_MASK_U64) as usize];
        if !union_other_quad(uf, quad) {
            for (dst, &entry) in part_order.iter_mut().zip(part_keys.iter()) {
                *dst = (entry & COMPACT_IDX_MASK_U64) as u32;
            }
            return;
        }
    }

    for k in part_keys.iter_mut() {
        let idx = *k & COMPACT_IDX_MASK_U64;
        let node = other_quad_node(&quads[idx as usize]);
        let key = uf_find(uf, node);
        *k = (u64::from(key) << 24) | idx;
    }
    part_keys.sort_unstable();
    for (dst, &k) in part_order.iter_mut().zip(part_keys.iter()) {
        *dst = (k & COMPACT_IDX_MASK_U64) as u32;
    }
}

/// Sorts one coplanar run of full-width `u32` quad indices (currently in emission order) by
/// connected-component 2D Morton key with original index tie-breaking.
fn sort_plane_full_width(
    quads: &[[TerrainVertex; 4]],
    axis: usize,
    run: &mut [u32],
    pairs: &mut Vec<(u16, u32)>,
) {
    let (u_axis, v_axis) = plane_axes(axis);
    let mut uf: [u16; 257] = std::array::from_fn(|k| k as u16);
    for &idx in run.iter() {
        if !union_plane_quad(&mut uf, &quads[idx as usize], u_axis, v_axis) {
            return;
        }
    }
    pairs.clear();
    pairs.reserve(run.len());
    for &idx in run.iter() {
        let node = plane_quad_node(&quads[idx as usize], u_axis, v_axis);
        pairs.push((uf_find(&mut uf, node), idx));
    }
    pairs.sort_unstable();
    for (dst, &(_, idx)) in run.iter_mut().zip(pairs.iter()) {
        *dst = idx;
    }
}

/// Sorts an `OTHER` part of full-width `u32` quad indices (currently in emission order) by
/// connected-component 3D Morton key with original index tie-breaking.
fn sort_other_full_width(
    quads: &[[TerrainVertex; 4]],
    part: &mut [u32],
    uf: &mut Vec<u16>,
    pairs: &mut Vec<(u16, u32)>,
) {
    uf.clear();
    uf.extend(0..=OUTSIDE_3D);
    for &idx in part.iter() {
        if !union_other_quad(uf, &quads[idx as usize]) {
            return;
        }
    }
    pairs.clear();
    pairs.reserve(part.len());
    for &idx in part.iter() {
        let node = other_quad_node(&quads[idx as usize]);
        pairs.push((uf_find(uf, node), idx));
    }
    pairs.sort_unstable();
    for (dst, &(_, idx)) in part.iter_mut().zip(pairs.iter()) {
        *dst = idx;
    }
}

/// Full-width (`u32`, matching `Sides::ends`) fallback used when `quads.len() > compact_limit`.
/// Produces the exact same outside-in plane + connected-component Morton + emission-order
/// permutation as the 24-bit compact fast path without packing or masking quad indices.
#[cold]
fn sort_order_full_width(
    quads: &[[TerrainVertex; 4]],
    slots: &[u8],
    slot_ends: &[u32; 14],
    grouped: bool,
    order: &mut [u32],
    uf3d: &mut Vec<u16>,
) {
    let mut slot_starts = [0usize; 14];
    for (start, &prev_end) in slot_starts[1..].iter_mut().zip(&slot_ends[..13]) {
        *start = prev_end as usize;
    }
    let mut write = slot_starts;
    for (i, &part) in slots.iter().enumerate() {
        let p = usize::from(part);
        order[write[p]] = i as u32;
        write[p] += 1;
    }

    let mut pairs = Vec::new();
    for (p, (&start, &end_u32)) in slot_starts.iter().zip(slot_ends.iter()).enumerate() {
        let end = end_u32 as usize;
        if end - start <= 1 {
            continue;
        }
        let part = &mut order[start..end];
        match BUCKETS[slot(grouped, p).0] {
            Bucket::Side(axis, positive) => {
                part.sort_unstable_by_key(|&idx| {
                    let plane = total_order_key(canonical_plane(quads[idx as usize][0].pos[axis]));
                    (if positive { !plane } else { plane }, idx)
                });
                let mut run_start = 0;
                while run_start < part.len() {
                    let plane_bits =
                        canonical_plane(quads[part[run_start] as usize][0].pos[axis]).to_bits();
                    let mut run_end = run_start + 1;
                    while run_end < part.len()
                        && canonical_plane(quads[part[run_end] as usize][0].pos[axis]).to_bits()
                            == plane_bits
                    {
                        run_end += 1;
                    }
                    if run_end - run_start > 1 {
                        sort_plane_full_width(
                            quads,
                            axis,
                            &mut part[run_start..run_end],
                            &mut pairs,
                        );
                    }
                    run_start = run_end;
                }
            }
            Bucket::Other => {
                sort_other_full_width(quads, part, uf3d, &mut pairs);
            }
        }
    }
}

#[cfg(test)]
fn sort_with(
    solid: &mut [TerrainVertex],
    tints: &mut [u32],
    sources: &mut [TerrainSource],
    looks: &mut [QuadLook],
    grouped: bool,
    scratch: &mut SortScratch,
) -> Sides {
    sort_with_compact_limit(
        solid,
        tints,
        sources,
        looks,
        &mut [],
        grouped,
        scratch,
        MAX_COMPACT_QUADS,
    )
}

fn sort_with_compact_limit(
    solid: &mut [TerrainVertex],
    tints: &mut [u32],
    sources: &mut [TerrainSource],
    looks: &mut [QuadLook],
    greedy: &mut [[u8; 2]],
    grouped: bool,
    scratch: &mut SortScratch,
    compact_limit: usize,
) -> Sides {
    let SortScratch {
        slots,
        morton_keys,
        order,
        keys,
        crosser_keys,
        uf3d,
    } = scratch;
    let (quads, rest) = solid.as_chunks::<4>();
    debug_assert!(rest.is_empty(), "solid vertices come in quads");
    let quads_len = quads.len();
    let use_compact = quads_len <= compact_limit;
    let cutout = |q: &[TerrainVertex; 4]| q[0].layer & OPAQUE_LAYER == 0;
    // Each quad's part, by its place in mesh order (`slot`).
    let position = |b: usize, cutout: bool| match grouped {
        true => b + 7 * usize::from(cutout),
        false => b * 2 + usize::from(cutout),
    };
    slots.clear();
    slots.reserve(quads_len);
    morton_keys.clear();
    if use_compact {
        morton_keys.reserve(quads_len);
    }
    let mut counts = [0u32; 7];
    let mut slot_counts = [0u32; 14];
    let mut planes = [0f32; 7];
    let mut int_planes = [use_compact; 14];
    let mut bin_counts = [[0u32; 17]; 14];
    for (i, quad) in quads.iter().enumerate() {
        let face = tints
            .get(i)
            .and_then(|&tint| packed::baked_face(quad, tint));
        let (b, mut key, plane) = if let Some(face) = face {
            let axis = face.axis;
            let (u, v) = plane_axes(axis);
            let key = morton2d(face.block[u] as u8, face.block[v] as u8);
            (
                SIDE_BUCKET[axis][usize::from(face.dir == 0)],
                u16::from(key),
                Some(face.block[axis] as usize),
            )
        } else {
            let b = bucket(quad);
            let key = match BUCKETS[b] {
                Bucket::Side(axis, _) => single_cell_morton2d(quad, axis).map_or(256, u16::from),
                Bucket::Other => single_cell_morton3d(quad).unwrap_or(4096),
            };
            (b, key, None)
        };
        let is_cutout = cutout(quad);
        let part = position(b, is_cutout);
        slots.push(part as u8);
        slot_counts[part] += 1;
        if let Bucket::Side(axis, positive) = BUCKETS[b] {
            let p = canonical_plane(quad[0].pos[axis]);
            planes[b] = match (counts[b], positive) {
                (0, _) => p,
                (_, true) => planes[b].min(p),
                (_, false) => planes[b].max(p),
            };
            if int_planes[part] {
                match plane.or_else(|| integer_plane(p)) {
                    Some(plane_idx) => {
                        let bin = if positive { 16 - plane_idx } else { plane_idx };
                        key |= (bin as u16) << BIN_SHIFT;
                        bin_counts[part][bin] += 1;
                    }
                    None => int_planes[part] = false,
                }
            }
        }
        if use_compact {
            morton_keys.push(key);
        }
        counts[b] += 1;
    }
    let mut slot_starts = [0u32; 14];
    let mut slot_ends = [0u32; 14];
    let mut total = 0u32;
    for ((start, end), count) in slot_starts.iter_mut().zip(&mut slot_ends).zip(slot_counts) {
        *start = total;
        total += count;
        *end = total;
    }
    if quads_len <= 1 {
        return Sides {
            ends: slot_ends,
            grouped,
            split: true,
            planes,
        };
    }

    // For meshes within the 24-bit index limit (`quads_len <= MAX_COMPACT_QUADS`), axis-facing
    // parts with exact integer planes `0..=16` scatter directly into 17 outside-in bins in O(N)
    // and sort only tiny per-plane slices by `(morton2d, original_index)`, while fractional/
    // out-of-range axis parts and multi-quad `OTHER` parts sort via compact `u64` keys. Whenever
    // any quad on a plane (or in `OTHER`) crosses a cell boundary or extends outside `[0, 16]`,
    // that plane/part falls back to connected-component Morton keys so overlapping coplanar quads
    // keep exact emission order while independent cells stay Morton-clustered. Larger meshes bypass
    // 24-bit packing and run the full-width fallback with the exact same ordering.
    order.resize(quads_len, 0);
    if use_compact {
        debug_assert!(compact_limit <= MAX_COMPACT_QUADS);
        let mut use_int_bins = [false; 14];
        let mut bin_starts = [[0u32; 17]; 14];
        let mut key_starts = [0u32; 14];
        let mut key_ends = [0u32; 14];
        let mut key_total = 0u32;
        for p in 0..14 {
            let is_int_axis = slot(grouped, p).0 != OTHER && int_planes[p];
            use_int_bins[p] = is_int_axis;
            if is_int_axis {
                let mut off = slot_starts[p];
                for bin in 0..17 {
                    bin_starts[p][bin] = off;
                    off += bin_counts[p][bin];
                }
            } else if slot_counts[p] > 1 {
                key_starts[p] = key_total;
                key_total += slot_counts[p];
                key_ends[p] = key_total;
            }
        }

        if key_total > 0 {
            keys.resize(key_total as usize, 0);
        }
        let mut bin_write = bin_starts;
        let mut bin_has_crosser = [0u32; 14];
        let mut part_has_crosser = [false; 14];
        let mut key_write = key_starts;
        let mut direct_write = slot_starts;
        for (i, (quad, &part)) in quads.iter().zip(slots.iter()).enumerate() {
            let p = usize::from(part);
            let b = slot(grouped, p).0;
            if use_int_bins[p] {
                let bin = usize::from(morton_keys[i] >> BIN_SHIFT);
                let stored = morton_keys[i] & CELL_MASK;
                let m2 = if stored == 256 {
                    bin_has_crosser[p] |= 1u32 << bin;
                    0
                } else {
                    stored as u8
                };
                let dst = bin_write[p][bin] as usize;
                order[dst] = (u32::from(m2) << 24) | (i as u32);
                bin_write[p][bin] += 1;
            } else if slot_counts[p] <= 1 {
                order[direct_write[p] as usize] = i as u32;
                direct_write[p] += 1;
            } else {
                let key = match BUCKETS[b] {
                    Bucket::Side(axis, positive) => {
                        let plane = total_order_key(canonical_plane(quad[0].pos[axis]));
                        let plane = if positive { !plane } else { plane };
                        // Earlier quads may have a bin even if this part later left the integer path.
                        let stored = morton_keys[i] & CELL_MASK;
                        let m2 = if stored == 256 {
                            part_has_crosser[p] = true;
                            0
                        } else {
                            stored as u8
                        };
                        (u64::from(plane) << 32) | (u64::from(m2) << 24) | (i as u64)
                    }
                    Bucket::Other => {
                        let stored = morton_keys[i];
                        let m3 = if stored == 4096 {
                            part_has_crosser[p] = true;
                            0
                        } else {
                            stored
                        };
                        (u64::from(m3) << 24) | (i as u64)
                    }
                };
                let dst = key_write[p] as usize;
                keys[dst] = key;
                key_write[p] += 1;
            }
        }

        for p in 0..14 {
            if use_int_bins[p] {
                let Bucket::Side(axis, _) = BUCKETS[slot(grouped, p).0] else {
                    unreachable!();
                };
                for bin in 0..17 {
                    let start = bin_starts[p][bin] as usize;
                    let end = bin_write[p][bin] as usize;
                    if end - start > 1 {
                        if bin_has_crosser[p] & (1u32 << bin) != 0 {
                            sort_plane_with_crossers(
                                quads,
                                axis,
                                &mut order[start..end],
                                crosser_keys,
                            );
                        } else {
                            order[start..end].sort_unstable();
                            for entry in &mut order[start..end] {
                                *entry &= COMPACT_IDX_MASK;
                            }
                        }
                    } else if end > start {
                        order[start] &= COMPACT_IDX_MASK;
                    }
                }
            } else if slot_counts[p] > 1 {
                let k_start = key_starts[p] as usize;
                let k_end = key_ends[p] as usize;
                let o_start = slot_starts[p] as usize;
                let o_end = slot_ends[p] as usize;
                if !part_has_crosser[p] {
                    keys[k_start..k_end].sort_unstable();
                    for (dst, &k) in order[o_start..o_end].iter_mut().zip(&keys[k_start..k_end]) {
                        *dst = (k & COMPACT_IDX_MASK_U64) as u32;
                    }
                } else {
                    match BUCKETS[slot(grouped, p).0] {
                        Bucket::Side(axis, _) => {
                            for k in &mut keys[k_start..k_end] {
                                *k &= COMPACT_PLANE_AND_IDX_MASK;
                            }
                            keys[k_start..k_end].sort_unstable();
                            let part_keys = &keys[k_start..k_end];
                            let part_order = &mut order[o_start..o_end];
                            for (dst, &k) in part_order.iter_mut().zip(part_keys.iter()) {
                                *dst = (k & COMPACT_IDX_MASK_U64) as u32;
                            }
                            let mut run_start = 0;
                            while run_start < part_keys.len() {
                                let plane = part_keys[run_start] >> 32;
                                let mut run_end = run_start + 1;
                                while run_end < part_keys.len()
                                    && (part_keys[run_end] >> 32) == plane
                                {
                                    run_end += 1;
                                }
                                if run_end - run_start > 1 {
                                    let run = &mut part_order[run_start..run_end];
                                    let mut has_crosser = false;
                                    for entry in run.iter_mut() {
                                        let idx = *entry;
                                        if let Some(m2) =
                                            single_cell_morton2d(&quads[idx as usize], axis)
                                        {
                                            *entry = (u32::from(m2) << 24) | idx;
                                        } else {
                                            has_crosser = true;
                                        }
                                    }
                                    if has_crosser {
                                        sort_plane_with_crossers(quads, axis, run, crosser_keys);
                                    } else {
                                        run.sort_unstable();
                                        for entry in run.iter_mut() {
                                            *entry &= COMPACT_IDX_MASK;
                                        }
                                    }
                                }
                                run_start = run_end;
                            }
                        }
                        Bucket::Other => {
                            sort_other_with_crossers(
                                quads,
                                &mut keys[k_start..k_end],
                                &mut order[o_start..o_end],
                                uf3d,
                            );
                        }
                    }
                }
            }
        }
    } else {
        sort_order_full_width(quads, slots, &slot_ends, grouped, order, uf3d);
    }

    let already_sorted = order
        .iter()
        .enumerate()
        .all(|(pos, &idx)| pos == idx as usize);
    if !already_sorted {
        // Apply `order` in place, one cycle at a time: walking a cycle
        // `i, order[i], order[order[i]], ...`, each slot takes the quad of
        // the next slot and the first slot's quad, saved aside, lands in
        // the last; `order[slot] = slot` marks slots done as they move.
        // This is the same permutation a scratch copy produced, without
        // retaining a duplicate of every quad (and tint/source/look, when
        // present) on each meshing thread.
        let tints_on = tints.len() == quads_len;
        let sources_on = sources.len() == quads_len;
        let looks_on = looks.len() == quads_len;
        let greedy_on = greedy.len() == quads_len;
        let solid_quads = solid.as_chunks_mut::<4>().0;
        for i in 0..quads_len {
            if order[i] as usize == i {
                continue;
            }
            let quad_tmp = solid_quads[i];
            let tint_tmp = tints_on.then(|| tints[i]);
            let source_tmp = sources_on.then(|| sources[i]);
            let look_tmp = looks_on.then(|| looks[i]);
            let greedy_tmp = greedy_on.then(|| greedy[i]);
            let mut slot = i;
            loop {
                let src = order[slot] as usize;
                order[slot] = slot as u32;
                if src == i {
                    solid_quads[slot] = quad_tmp;
                    if let Some(v) = tint_tmp {
                        tints[slot] = v;
                    }
                    if let Some(v) = source_tmp {
                        sources[slot] = v;
                    }
                    if let Some(v) = look_tmp {
                        looks[slot] = v;
                    }
                    if let Some(v) = greedy_tmp {
                        greedy[slot] = v;
                    }
                    break;
                }
                solid_quads[slot] = solid_quads[src];
                if tints_on {
                    tints[slot] = tints[src];
                }
                if sources_on {
                    sources[slot] = sources[src];
                }
                if looks_on {
                    looks[slot] = looks[src];
                }
                if greedy_on {
                    greedy[slot] = greedy[src];
                }
                slot = src;
            }
        }
    }
    Sides {
        ends: slot_ends,
        grouped,
        split: true,
        planes,
    }
}

#[cfg(test)]
mod tests;
