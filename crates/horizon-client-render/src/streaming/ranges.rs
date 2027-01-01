//! View distance, arrival tracking, ring bands, extra-area covers, and range queries.
use super::*;
use crate::mod_chunk_tickets::ModTickets;
use horizon_core::chunk_alias::LevelAlias;
use std::collections::HashSet;

/// `ChunkTrackingView.isInViewDistance`: whether the column (x, z) is drawn
/// at this render distance around `center`, the camera's column
/// (`SectionOcclusionGraph.isInViewDistance`). Each axis gets a column of
/// slack, so this reaches past the circle of `radius` columns.
pub fn in_view_distance(center: (i32, i32), radius: i32, x: i32, z: i32) -> bool {
    let gap = |d: i32| i64::from((d.abs() - 1).max(0));
    let (dx, dz) = (gap(x - center.0), gap(z - center.1));
    dx * dx + dz * dz < i64::from(radius) * i64::from(radius)
}
/// How long a view's columns are waited for (`ViewArrival`): a server may never
/// fill it.
pub(super) const VIEW_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// Whether the columns of a view (centre, radius) have all arrived, as a client
/// sees them come: a server forgets the old view's columns, then sends the new
/// ones nearest first, so the view's outermost ones come last. Single player
/// joins its integrated server the same way, so `Streaming::busy` cannot see
/// what is not sent yet.
#[derive(Default)]
pub struct ViewArrival {
    pub(super) view: ((i32, i32), i32),
    pub(super) since: Option<std::time::Instant>,
    pub(super) arrived: bool,
}
impl ViewArrival {
    /// Whether columns of `view` have yet to arrive (`has`): its outermost ones,
    /// at both ends of each of its rows and columns (`in_view_distance`). Once
    /// they have, false until the view changes; false too once it is no longer
    /// `recent`, and for a radius below 0 (no view).
    pub fn arriving(
        &mut self,
        view: ((i32, i32), i32),
        now: std::time::Instant,
        has: impl Fn((i32, i32)) -> bool,
    ) -> bool {
        if self.since.is_none() || view != self.view {
            (self.view, self.since, self.arrived) = (view, Some(now), false);
        }
        if self.arrived || view.1 < 0 || !self.recent(now) {
            return false;
        }
        let incomplete = self.arrival_incomplete(has);
        self.arrived = !incomplete;
        incomplete
    }

    /// Whether the tracked view still lacks a perimeter column, even after
    /// the UI stopped waiting or a level change cleared the columns.
    pub fn arrival_incomplete(&self, has: impl Fn((i32, i32)) -> bool) -> bool {
        let ((x, z), r) = self.view;
        if self.since.is_none() || r < 0 {
            return false;
        }
        !(-r..=r).all(|d| {
            // How far row (and column) `d` reaches: `in_view_distance` solved for it.
            let gap = i64::from((d.abs() - 1).max(0));
            let room = i64::from(r).pow(2) - gap * gap;
            room <= 0 || {
                let e = (room - 1).isqrt() as i32 + 1;
                // Both ends of row `d`, and of column `d`.
                [-e, e]
                    .into_iter()
                    .all(|e| has((x + d, z + e)) && has((x + e, z + d)))
            }
        })
    }
    /// Whether the view `arriving` was last given changed less than `VIEW_WAIT`
    /// ago: until then sections meshed are its terrain coming in, later an edit's.
    pub fn recent(&self, now: std::time::Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) < VIEW_WAIT)
    }
}
/// The rings around a `/forceload`ed chunk, in chunks. Vanilla's FORCED
/// ticket is level 31 (`ChunkMap.FORCED_TICKET_LEVEL`), the level rises one
/// per ring (`ChunkTracker.computeLevelFromNeighbor`), and the level picks
/// the column's status (`ChunkLevel.generationStatus`): full (33) two rings
/// out, features (34) at three, terrain (35) at four.
pub(super) const FORCED_FULL_RING: i32 = 2;
pub(super) const FORCED_FEATURES_RING: i32 = 3;
pub(super) const FORCED_TERRAIN_RING: i32 = 4;
/// How far past the stored chunks an aliased level's areas reach (`Ranges::images`): the widest
/// view distance with the generation margins and rings past it.
pub(super) const IMAGE_REACH: i32 = 48;

/// The compact footprints holding stored chunk `key`: with an alias, those of
/// the tickets placed at all of its aliases together.
pub(super) fn compact_at_alias(
    tickets: &ModTickets,
    alias: &LevelAlias,
    key: (i32, i32),
) -> Option<crate::mod_chunk_tickets::CompactForced> {
    if !alias.is_some() {
        return tickets.compact_at(key);
    }
    use crate::mod_chunk_tickets::CenterLoader;
    let mut vanilla = false;
    let mut all: Option<crate::mod_chunk_tickets::CompactForced> = None;
    for (x, z) in tickets.chunks().filter(|&(x, z)| alias.chunk(x, z) == key) {
        let Some(compact) = tickets.compact_at((x, z)) else {
            vanilla = true;
            continue;
        };
        let all = all.get_or_insert_default();
        all.also_vanilla |= compact.also_vanilla;
        all.compact_1x1 |= compact.compact_1x1;
        all.compact_3x3 |= compact.compact_3x3;
        // The stored chunk's loaders stand at its own blocks, not at the alias's.
        all.loader = CenterLoader::preferred(all.loader, compact.loader.map(|l| l.stored(alias)));
    }
    if let Some(all) = &mut all {
        all.also_vanilla |= vanilla;
    }
    all
}
/// Whether one of `tickets` holds chunk (`x`, `z`): with an alias, a ticket placed at any alias
/// of the same stored chunk does.
pub(super) fn mod_holds_at(tickets: &ModTickets, alias: &LevelAlias, x: i32, z: i32) -> bool {
    if !alias.is_some() {
        return tickets.holds((x, z));
    }
    let key = alias.chunk(x, z);
    tickets.chunks().any(|(cx, cz)| alias.chunk(cx, cz) == key)
}
/// No alias, for the ranges of a level without one.
#[cfg(test)]
pub(super) static NO_ALIAS: LevelAlias = LevelAlias::NONE;
/// The areas kept loaded: circles around the player and `extra`, and forced chunks.
pub(super) struct Ranges<'a> {
    /// The level's chunk alias. The areas are given at stored chunks, and a stored chunk counts
    /// as near one when an alias of it beside the stored ones is (`images`).
    pub(super) alias: &'a LevelAlias,
    pub(super) center: (i32, i32),
    pub(super) radius: i32,
    pub(super) extra: &'a [((i32, i32), i32)],
    pub(super) forced: &'a HashSet<(i32, i32)>,
    /// `extra` indexed by a grid or buckets: coverage queries without a
    /// scan of every area.
    pub(super) cover: Option<&'a ExtraCover>,
    /// The combined `forced` set by distance (`Streaming::forced_cover`), while it matches.
    pub(super) forced_cover: Option<&'a ForcedCover>,
    pub(super) band: Option<&'a Band>,
}
/// The chunks a pregeneration task (`/pregen`) wants lit now: rows `z0..=z1`
/// of the columns `x0..=x1`, those within `circle` (a centre and a radius in
/// chunks) when there is one. Like an extra area, it finishes its chunks and
/// the ring around them, so that its own chunks can be lit, and generation
/// reaches past that. A task moves it down a strip of columns a row at a
/// time, so each chunk is generated once and only the rows in flight stay
/// loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub circle: Option<((i32, i32), i32)>,
}
impl Band {
    /// The same band moved `dx`, `dz` chunks.
    pub fn shift(&mut self, dx: i32, dz: i32) {
        self.x0 += dx;
        self.x1 += dx;
        self.z0 += dz;
        self.z1 += dz;
        if let Some(((cx, cz), _)) = &mut self.circle {
            *cx += dx;
            *cz += dz;
        }
    }
    /// Whether (x, z) lies within `margin` (Chebyshev) of one of the band's
    /// chunks: the square of side `2 * margin + 1` around it meets the
    /// rectangle at a point inside the circle.
    pub fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        let (x0, x1) = (
            x.saturating_sub(margin).max(self.x0),
            x.saturating_add(margin).min(self.x1),
        );
        let (z0, z1) = (
            z.saturating_sub(margin).max(self.z0),
            z.saturating_add(margin).min(self.z1),
        );
        if x0 > x1 || z0 > z1 {
            return false;
        }
        self.circle.is_none_or(|((cx, cz), r)| {
            let dx = i64::from(cx.clamp(x0, x1)) - i64::from(cx);
            let dz = i64::from(cz.clamp(z0, z1)) - i64::from(cz);
            dx * dx + dz * dz <= i64::from(r) * i64::from(r)
        })
    }
    /// The band's chunks go after the players' (lower runs first), row by
    /// row, as the task wants them lit.
    pub(super) fn priority(&self, x: i32, z: i32) -> i64 {
        AFTER_PLAYERS
            + (i64::from(z - self.z0 + 8).max(0) << 20)
            + i64::from(x - self.x0 + 8).max(0)
    }
}

/// For every column near the extra areas, how far it lies outside the
/// nearest one's square (Chebyshev distance less its radius; 0 inside). A server has an area per player, and streaming asks of every
/// loaded and wanted column whether one reaches it, several times a tick:
/// with fifty players, a scan of fifty squares per question.
///
/// Areas spread too far apart for that grid (players thousands of blocks from
/// each other) are found by the square of [`Self::BUCKET`] columns their centre
/// is in instead, which also answers which centre is nearest a column
/// (`Ranges::distance`, asked of every wanted column to rank it).
pub(super) struct ExtraCover {
    pub(super) extra: Vec<((i32, i32), i32)>,
    pub(super) grid: Option<CoverGrid>,
    /// The indices in `extra` of the areas centred in each bucket.
    pub(super) buckets: FxHashMap<(i32, i32), Vec<u32>>,
    /// The buckets' bounding box, inclusive: (x0, z0, x1, z1).
    pub(super) bucket_box: (i32, i32, i32, i32),
    /// The largest radius in `extra`.
    pub(super) radius: i32,
}
pub(super) struct CoverGrid {
    pub(super) x0: i32,
    pub(super) z0: i32,
    pub(super) width: u32,
    pub(super) depth: u32,
    pub(super) cells: Box<[i8]>,
}
impl ExtraCover {
    /// The largest margin the grid answers for; beyond it (and outside the
    /// grid) a column is further than that from every square.
    pub(super) const REACH: i32 = 4;
    /// The largest grid, in columns (a mebibyte).
    const CELLS: u64 = 1 << 20;
    /// The side of a bucket, in columns.
    const BUCKET: i32 = 64;
    /// The farthest centre kept in buckets: far enough for any world border.
    const LIMIT: i32 = 1 << 26;
    pub(super) fn matching<'a>(
        cover: &'a Option<ExtraCover>,
        extra: &[((i32, i32), i32)],
    ) -> Option<&'a ExtraCover> {
        cover.as_ref().filter(|c| c.extra == extra)
    }
    /// [`Self::matching`], told whether `cover` is known to match: the
    /// comparison reads every area, and `update` asks for each column it
    /// looks at (a server holds an area per player).
    pub(super) fn current<'a>(
        cover: &'a Option<ExtraCover>,
        extra: &[((i32, i32), i32)],
        known: bool,
    ) -> Option<&'a ExtraCover> {
        if known {
            debug_assert!(cover.as_ref().is_none_or(|c| c.extra == extra));
            return cover.as_ref();
        }
        Self::matching(cover, extra)
    }
    /// Rebuild the coverage index if `extra` changed; none for one area or none
    /// (a scan is as quick).
    pub(super) fn refresh(cover: &mut Option<ExtraCover>, extra: &[((i32, i32), i32)]) {
        if cover.as_ref().is_some_and(|c| c.extra == extra) {
            return;
        }
        *cover = Self::new(extra);
    }
    pub(super) fn new(extra: &[((i32, i32), i32)]) -> Option<Self> {
        if extra.len() < 2
            || extra.iter().any(|&((x, z), r)| {
                !(0..=64).contains(&r) || x.abs() > Self::LIMIT || z.abs() > Self::LIMIT
            })
        {
            return None;
        }
        let mut buckets: FxHashMap<(i32, i32), Vec<u32>> = FxHashMap::default();
        let mut bucket_box = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (i, &((x, z), _)) in extra.iter().enumerate() {
            let key = (x.div_euclid(Self::BUCKET), z.div_euclid(Self::BUCKET));
            buckets.entry(key).or_default().push(i as u32);
            bucket_box = (
                bucket_box.0.min(key.0),
                bucket_box.1.min(key.1),
                bucket_box.2.max(key.0),
                bucket_box.3.max(key.1),
            );
        }
        Some(Self {
            extra: extra.to_vec(),
            grid: CoverGrid::new(extra),
            buckets,
            bucket_box,
            radius: extra.iter().map(|&(_, r)| r).max().unwrap_or(0),
        })
    }
    /// Whether (x, z) is within `margin` of an area's square, for a
    /// `margin` up to `REACH`.
    pub(super) fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        if let Some(grid) = &self.grid {
            return grid.within(x, z, margin);
        }
        let reach = self.radius + margin;
        let (kx0, kx1) = (
            (x.saturating_sub(reach)).div_euclid(Self::BUCKET),
            (x.saturating_add(reach)).div_euclid(Self::BUCKET),
        );
        let (kz0, kz1) = (
            (z.saturating_sub(reach)).div_euclid(Self::BUCKET),
            (z.saturating_add(reach)).div_euclid(Self::BUCKET),
        );
        (kz0..=kz1).any(|kz| {
            (kx0..=kx1).any(|kx| {
                self.buckets.get(&(kx, kz)).is_some_and(|areas| {
                    areas.iter().any(|&i| {
                        let ((cx, cz), r) = self.extra[i as usize];
                        (i64::from(x) - i64::from(cx))
                            .abs()
                            .max((i64::from(z) - i64::from(cz)).abs())
                            <= i64::from(r + margin)
                    })
                })
            })
        })
    }
    /// The squared distance from (x, z) to the nearest area's centre.
    /// Buckets are searched ring by ring outwards: once the nearest found is
    /// no further than the next ring can be, the search stops.
    pub(super) fn nearest_sq(&self, x: i32, z: i32) -> i64 {
        let d = |i: u32| {
            let (c, _) = self.extra[i as usize];
            let (dx, dz) = (i64::from(x) - i64::from(c.0), i64::from(z) - i64::from(c.1));
            dx * dx + dz * dz
        };
        let (qx, qz) = (x.div_euclid(Self::BUCKET), z.div_euclid(Self::BUCKET));
        let (x0, z0, x1, z1) = self.bucket_box;
        let last = (qx - x0)
            .abs()
            .max((qx - x1).abs())
            .max((qz - z0).abs())
            .max((qz - z1).abs());
        let mut best = i64::MAX;
        let mut looked = 0usize;
        for ring in 0..=last {
            let mut look = |kx: i32, kz: i32| {
                looked += 1;
                if let Some(areas) = self.buckets.get(&(kx, kz)) {
                    best = areas.iter().map(|&i| d(i)).fold(best, i64::min);
                }
            };
            if ring == 0 {
                look(qx, qz);
            } else {
                for k in -ring..=ring {
                    look(qx + k, qz - ring);
                    look(qx + k, qz + ring);
                }
                for k in 1 - ring..ring {
                    look(qx - ring, qz + k);
                    look(qx + ring, qz + k);
                }
            }
            // Every centre in a further ring is more than `ring` buckets away
            // on one axis.
            let bound = i64::from(ring) * i64::from(Self::BUCKET);
            if best <= bound * bound {
                break;
            }
            // Far from every area: a scan costs less than more empty rings.
            if looked > self.extra.len() * 4 {
                return (0..self.extra.len() as u32).map(d).fold(best, i64::min);
            }
        }
        best
    }
}
impl CoverGrid {
    /// None for areas too far apart for [`ExtraCover::CELLS`].
    pub(super) fn new(extra: &[((i32, i32), i32)]) -> Option<Self> {
        let k = i64::from(ExtraCover::REACH);
        let (mut x0, mut z0, mut x1, mut z1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for &((x, z), r) in extra {
            let (x, z, r) = (i64::from(x), i64::from(z), i64::from(r) + k);
            (x0, z0, x1, z1) = (x0.min(x - r), z0.min(z - r), x1.max(x + r), z1.max(z + r));
        }
        let (width, depth) = ((x1 - x0 + 1) as u64, (z1 - z0 + 1) as u64);
        if width * depth > ExtraCover::CELLS {
            return None;
        }
        let (x0, z0, width, depth) = (x0 as i32, z0 as i32, width as u32, depth as u32);
        let mut cells =
            vec![(ExtraCover::REACH + 1) as i8; (width * depth) as usize].into_boxed_slice();
        // Inside a square counts as 0: no margin asked for is below it. Each
        // row of a square is a run of one value with a slope at either end.
        let lower = |run: &mut [i8], v: i8| run.iter_mut().for_each(|c| *c = (*c).min(v));
        for &((cx, cz), r) in extra {
            let reach = r + ExtraCover::REACH;
            for dz in -reach..=reach {
                let start = (cz + dz - z0) as usize * width as usize + (cx - x0) as usize;
                let row = &mut cells[start - reach as usize..=start + reach as usize];
                let flat = dz.abs().max(r);
                let centre = reach as usize;
                lower(
                    &mut row[centre - flat as usize..=centre + flat as usize],
                    (flat - r) as i8,
                );
                for d in flat + 1..=reach {
                    let v = (d - r) as i8;
                    lower(&mut row[centre - d as usize..=centre - d as usize], v);
                    lower(&mut row[centre + d as usize..=centre + d as usize], v);
                }
            }
        }
        Some(Self {
            x0,
            z0,
            width,
            depth,
            cells,
        })
    }
    pub(super) fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        let (dx, dz) = (
            x.wrapping_sub(self.x0) as u32,
            z.wrapping_sub(self.z0) as u32,
        );
        dx < self.width
            && dz < self.depth
            && i32::from(self.cells[(dz * self.width + dx) as usize]) <= margin
    }
}
impl Ranges<'_> {
    /// `distance`, or the band's nearer priority close to it.
    pub(super) fn priority(&self, x: i32, z: i32) -> i64 {
        let own = self.distance(x, z);
        match (self.band, self.band_image(x, z, 4)) {
            (Some(band), Some((x, z))) => own.min(band.priority(x, z)),
            _ => own,
        }
    }
    pub(super) fn player_distance(&self, x: i32, z: i32) -> i64 {
        let d = |c: (i32, i32)| {
            let (dx, dz) = (i64::from(x - c.0), i64::from(z - c.1));
            dx * dx + dz * dz
        };
        let main = (self.radius >= 0).then(|| d(self.center));
        if let Some(cover) = self.cover {
            let extra = cover.nearest_sq(x, z);
            return main.map_or(extra, |m| m.min(extra));
        }
        let extra = self.extra.iter().map(|(c, _)| d(*c)).min();
        match (main, extra) {
            (Some(m), Some(e)) => m.min(e),
            (Some(m), None) => m,
            (None, Some(e)) => e,
            (None, None) => d(self.center),
        }
    }

    /// How far past the view distance chunks are generated, and how far around
    /// a finished chunk (`near_finished`): decorated chunks need their
    /// neighbours generated too.
    pub(super) fn margins(decorates: bool) -> (i32, i32) {
        if decorates { (3, 2) } else { (1, 1) }
    }
    /// Chunks generation asks for: loaded from the save, or generated as protos.
    pub(super) fn requested(&self, x: i32, z: i32, decorates: bool) -> bool {
        let (margin, reach) = Self::margins(decorates);
        self.in_range(x, z, margin) || self.near_finished(x, z, reach)
    }
    /// Finished columns kept when they arrive: within two of the view distance
    /// or next to a finished chunk, and every column generation asked for (a
    /// saved one loads finished; dropping it had it asked for and loaded again
    /// every frame).
    pub(super) fn chunk_kept(&self, x: i32, z: i32, decorates: bool) -> bool {
        self.in_range(x, z, 2) || self.near_finished(x, z, 1) || self.requested(x, z, decorates)
    }
    /// Columns unloaded: past every column kept.
    pub(super) fn unloaded(&self, x: i32, z: i32, decorates: bool) -> bool {
        !self.in_range(x, z, 3) && !self.near_finished(x, z, Self::margins(decorates).1)
    }
    /// Whether a chunk finished here (`in_range(_, _, 1)`) lies within `reach`
    /// chunks of (x, z) on both axes: its decoration needs its 3x3 neighbours
    /// decorated, which need their own 3x3 neighbours generated. The ranges are
    /// circles, so a fixed margin alone misses the corners of those squares
    /// (render distance 2 never finished the chunks next to the player).
    pub(super) fn near_finished(&self, x: i32, z: i32, reach: i32) -> bool {
        if !self.alias.is_some() {
            return self.near_finished_flat(x, z, reach);
        }
        self.images(x, z)
            .any(|(x, z)| self.near_finished_flat(x, z, reach))
    }
    /// The stored chunk chunk (`x`, `z`) names: itself, without an alias.
    pub(super) fn stored(&self, x: i32, z: i32) -> (i32, i32) {
        self.alias.chunk(x, z)
    }
    /// The positions of stored chunk (`x`, `z`) an area at stored chunks can be near: itself, and
    /// on an aliased level its aliases within [`IMAGE_REACH`] of a stored chunk.
    pub(super) fn images(&self, x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
        let mut images: SmallVec<[(i32, i32); 4]> = smallvec::smallvec![(x, z)];
        self.alias
            .aliases_near(x, z, IMAGE_REACH, |at| images.push(at));
        images.into_iter()
    }
    pub(super) fn near_finished_flat(&self, x: i32, z: i32, reach: i32) -> bool {
        let gap = |d: i32| i64::from((d.abs() - reach).max(0));
        let (dx, dz) = (gap(x - self.center.0), gap(z - self.center.1));
        let r = i64::from(self.radius + 1);
        // The extra areas are squares: their finished square grown by `reach`.
        (self.radius >= 0 && dx * dx + dz * dz <= r * r)
            || self.in_extra(x, z, 1 + reach)
            || self.in_band(x, z, 1 + reach)
    }
    pub(super) fn in_range(&self, x: i32, z: i32, margin: i32) -> bool {
        if !self.alias.is_some() {
            return self.in_range_flat(x, z, margin);
        }
        self.images(x, z)
            .any(|(x, z)| self.in_range_flat(x, z, margin))
    }
    pub(super) fn in_range_flat(&self, x: i32, z: i32, margin: i32) -> bool {
        self.in_main_range(x, z, margin)
            || self.in_extra(x, z, margin)
            || self.in_band(x, z, margin)
    }
    /// Within `margin` of the pregeneration band, at any position naming stored chunk (`x`, `z`).
    pub(super) fn in_band(&self, x: i32, z: i32, margin: i32) -> bool {
        self.band_image(x, z, margin).is_some()
    }
    /// The position naming stored chunk (`x`, `z`) within `margin` of the pregeneration band:
    /// itself, or an alias. A band can reach much farther past the stored chunks than
    /// [`IMAGE_REACH`] (a wide square or circle across an aliased edge), so its aliases are asked
    /// out to the band's far edge.
    pub(super) fn band_image(&self, x: i32, z: i32, margin: i32) -> Option<(i32, i32)> {
        let band = self.band?;
        if band.within(x, z, margin) {
            return Some((x, z));
        }
        if !self.alias.is_some() {
            return None;
        }
        let reach = [band.x0, band.x1, band.z0, band.z1]
            .into_iter()
            .map(|v| v.unsigned_abs())
            .max()
            .unwrap_or(0)
            .saturating_add(margin.unsigned_abs())
            .min(i32::MAX as u32) as i32;
        let mut image = None;
        self.alias.aliases_near(x, z, reach, |(ax, az)| {
            if image.is_none() && band.within(ax, az, margin) {
                image = Some((ax, az));
            }
        });
        image
    }
    /// Within `margin` of an extra area's square (Chebyshev distance, as
    /// vanilla's ticket levels spread).
    pub(super) fn in_extra(&self, x: i32, z: i32, margin: i32) -> bool {
        if let Some(cover) = self.cover
            && (0..=ExtraCover::REACH).contains(&margin)
        {
            return cover.within(x, z, margin);
        }
        self.extra
            .iter()
            .any(|&(c, radius)| (x - c.0).abs().max((z - c.1).abs()) <= radius + margin)
    }
    /// The columns meshed for drawing: those vanilla draws around the
    /// player (`in_view_distance`), and forced ones.
    pub(super) fn in_view(&self, x: i32, z: i32) -> bool {
        self.images(x, z).any(|(x, z)| {
            in_view_distance(self.center, self.radius, x, z) || self.forced.contains(&(x, z))
        })
    }
    pub(super) fn in_main_range(&self, x: i32, z: i32, margin: i32) -> bool {
        let r = i64::from(self.radius + margin);
        let (dx, dz) = (i64::from(x - self.center.0), i64::from(z - self.center.1));
        if self.radius >= 0 && dx * dx + dz * dz <= r * r {
            return true;
        }
        self.near_forced(x, z, margin)
    }
}
