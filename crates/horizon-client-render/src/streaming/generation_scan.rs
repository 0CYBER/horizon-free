//! Generation candidate scanning, decoration ordering, and decorated-set bookkeeping.
use super::*;
use crate::{
    chunk_map::ChunkMembershipDelta,
    fast_hash::{FxHashMap, FxHashSet},
    world::World,
};
use horizon_world::worldgen::decoration_order::DecorationOrder;
use std::sync::Arc;

/// The chunks `wanted` in the order they decorate: by rank, lowest first. No
/// two share a rank, so only the chunks without one yet need their distance:
/// those no ticket reached (forced and extra areas) are ranked after every
/// other, nearest first. The pass that pops them stops once the workers are
/// busy, usually long before the last, so a heap orders only what it takes. A
/// server with players spread over the map holds tens of thousands of proto
/// chunks; measuring and sorting them all every tick took a fifth of its tick.
pub(super) fn decoration_queue(
    order: &mut DecorationOrder,
    wanted: impl Iterator<Item = (i32, i32)>,
    distance: impl Fn(i32, i32) -> i64,
) -> std::collections::BinaryHeap<std::cmp::Reverse<(u64, i32, i32)>> {
    let mut ranked = Vec::new();
    let mut fresh = Vec::new();
    for (x, z) in wanted {
        match order.rank(x, z) {
            Some(rank) => ranked.push(std::cmp::Reverse((rank, x, z))),
            None => fresh.push((distance(x, z), x, z)),
        }
    }
    fresh.sort_unstable();
    for (_, x, z) in fresh {
        ranked.push(std::cmp::Reverse((order.rank_or_append(x, z), x, z)));
    }
    std::collections::BinaryHeap::from(ranked)
}

/// Keep only decoration ranks that can still matter: within the active ranges
/// (where arriving protos are kept) or already held in `protos`. Out-of-range
/// `generating` chunks are dropped on arrival (`Done::Proto`), so keeping
/// their old ranks would let them override a later band's row-by-row order.
pub(super) fn retain_decoration_order(
    order: &mut DecorationOrder,
    ranges: &Ranges<'_>,
    protos: &FxHashMap<(i32, i32), Option<Proto>>,
) {
    order.retain(|x, z| {
        ranges.in_range(x, z, 4) || ranges.near_finished(x, z, 2) || protos.contains_key(&(x, z))
    });
}

/// Inputs to the decoration blocking predicate (`waits_for`): whether an
/// undecorated chunk can still be decorated and therefore must hold back
/// higher-ranked overlapping neighbours within Chebyshev distance 2.
pub(super) struct DecorationWait<'a> {
    pub(super) ranges: &'a Ranges<'a>,
    pub(super) world: &'a World,
    pub(super) decorated: &'a FxHashSet<(i32, i32)>,
    pub(super) protos: &'a FxHashMap<(i32, i32), Option<Proto>>,
    pub(super) generating: &'a FxHashSet<(i32, i32)>,
    pub(super) failed: &'a FxHashSet<(i32, i32)>,
    pub(super) saves_beside_final: bool,
}

impl DecorationWait<'_> {
    // Generation requests the full 3x3 of a decoration target. Tickets
    // and bands have an extra ring, and near_finished(_, _, 2) includes
    // the corners of the player view. Keep the explicit checks across
    // alias seams and wherever a final or failed neighbour could block.
    pub(super) fn needs_neighbour_checks(&self) -> bool {
        self.ranges.alias.is_some() || !self.saves_beside_final || !self.failed.is_empty()
    }

    pub(super) fn wants(&self, x: i32, z: i32) -> bool {
        !self.decorated.contains(&(x, z))
            && !self.failed.contains(&(x, z))
            && !self.world.chunks.contains_key(&(x, z))
            && (self.ranges.in_range(x, z, 2) || self.ranges.near_finished(x, z, 1))
    }

    pub(super) fn waits_for(&self, x: i32, z: i32) -> bool {
        if !self.needs_neighbour_checks() {
            return self.wants(x, z);
        }
        let (x, z) = self.ranges.stored(x, z);
        self.wants(x, z)
            && (-1..=1).all(|dz| {
                (-1..=1).all(|dx| {
                    let n = self.ranges.stored(x + dx, z + dz);
                    if self.world.chunks.contains_key(&n) {
                        self.saves_beside_final
                    } else {
                        // A column that failed to decorate has its terrain: others decorate
                        // over it.
                        self.protos.contains_key(&n)
                            || !self.failed.contains(&n)
                                && (self.generating.contains(&n)
                                    || self.ranges.requested(n.0, n.1, true))
                    }
                })
            })
    }
}

/// When `complete_commit`'s `decorated` cleanup has to run: only after something that keeps a mark
/// (a proto, a finishing job, a resident or lent chunk) may have left it without one.
#[derive(Default)]
pub(super) struct DecoratedScan {
    /// What the last update saw. A difference alone is no reason to run; debug builds check then
    /// that the cleanup had nothing to do.
    pub(super) seen: Option<DecoratedSeen>,
    /// A keeper left, or a mark came without one.
    pub(super) dirty: bool,
    /// Columns were lent at the last update: any change may then have taken one back.
    pub(super) lent: bool,
}
impl DecoratedScan {
    /// Whether the cleanup has to run now, and whether anything changed at all since the last
    /// update.
    pub(super) fn due(&mut self, seen: DecoratedSeen, world: &World) -> (bool, bool) {
        let changed = self.seen != Some(seen);
        let kept_chunks = self.seen.is_some_and(|last| {
            last.chunks.0 == seen.chunks.0 && only_gained_columns(world, last.chunks.1)
        });
        let lent = seen.lent.0 != 0;
        let due =
            std::mem::take(&mut self.dirty) || !kept_chunks || (changed && (lent || self.lent));
        (self.lent, self.seen) = (lent, Some(seen));
        (due, changed)
    }
}

/// The sets that keep a `decorated` mark, as far as a change shows in a count: the world's
/// membership (identity and revision), the lent columns and the sizes of the protos and finishing
/// jobs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DecoratedSeen {
    pub(super) chunks: (u64, u64),
    pub(super) lent: (usize, usize),
    pub(super) protos: usize,
    pub(super) finishing: usize,
}

impl DecoratedSeen {
    pub(super) fn of(s: &Streaming, world: &World) -> Self {
        Self {
            chunks: (
                world.chunks.touch_cursor().0,
                world.chunks.membership_revision(),
            ),
            lent: s
                .lent
                .as_ref()
                .map_or((0, 0), |l| (Arc::as_ptr(l) as usize, l.len())),
            protos: s.protos.len(),
            finishing: s.finishing.len(),
        }
    }
}

/// Snapshot only after a scan found no missing candidates. Public range fields
/// and `World::chunks` can change without going through Streaming, so compare
/// their values and structural membership token rather than a frame timeout.
///
/// A scan also keeps every candidate it found, nearest first (`plan`): while
/// the ranges stay the same and no column leaves (`World::chunks` removals, or
/// `invalidate` for proto chunks dropped), no column becomes wanted, so the
/// next batches are the plan's entries still missing. A full scan looks at
/// every column of the areas (thousands at render distance 32), and one ran
/// whenever a worker finished: it took a quarter of the thread that runs
/// `Streaming::update` while a world loaded.
#[derive(Default)]
pub(super) struct GenerationScan {
    /// The last full scan found no missing column, and none can be missing since: a job's
    /// result clears it only when nothing holds its column (`Streaming::column_settled`).
    pub(super) exhausted: bool,
    /// The level's ground is shared with other streamers (`own` or `lent`), whose changes are
    /// not seen here: every result has the areas scanned again.
    pub(super) shared: bool,
    /// Something happened since the last scan that skipping the next one relies on being
    /// harmless: debug builds check it against a full scan.
    pub(super) unchecked: bool,
    pub(super) center: (i32, i32),
    pub(super) radius: i32,
    pub(super) extra: Vec<((i32, i32), i32)>,
    pub(super) forced: HashSet<(i32, i32)>,
    pub(super) band: Option<Band>,
    pub(super) chunk_revision: u64,
    pub(super) plan: Vec<(i64, i32, i32)>,
    /// Entries before it are no longer missing.
    pub(super) next: usize,
    /// What `plan` was made for: the ranges and decoration; the chunk
    /// map's revision is `chunk_revision`.
    pub(super) plan_basis: Option<bool>,
}
impl GenerationScan {
    pub(super) fn same_ranges(&self, ranges: &Ranges<'_>) -> bool {
        self.center == ranges.center
            && self.radius == ranges.radius
            && self.extra == ranges.extra
            && self.forced == *ranges.forced
            && self.band.as_ref() == ranges.band
    }
    /// Whether the last scan's empty answer still holds: same ranges, no result that left its
    /// column missing, and no column gone from the chunk map.
    pub(super) fn unchanged(&mut self, ranges: &Ranges<'_>, world: &World) -> bool {
        if !self.exhausted || !self.same_ranges(ranges) {
            return false;
        }
        let revision = world.chunks.membership_revision();
        if revision != self.chunk_revision {
            if self.shared || !only_gained_columns(world, self.chunk_revision) {
                return false;
            }
            self.chunk_revision = revision;
            self.unchecked = true;
        }
        true
    }
    /// Keep track of whether other streamers share the level's ground.
    pub(super) fn set_shared(&mut self, shared: bool) {
        if self.shared != shared {
            self.shared = shared;
            self.invalidate();
        }
    }
    /// A column may be wanted again (a proto chunk was dropped): the next
    /// call scans the areas again.
    pub(super) fn invalidate(&mut self) {
        self.exhausted = false;
        self.plan_basis = None;
    }
    /// Whether `plan` still holds every candidate: same ranges, and no
    /// column left the chunk map since it was made.
    pub(super) fn plan_holds(&mut self, input: &GenerationInputs<'_>) -> bool {
        if self.plan_basis != Some(input.decorates) || !self.same_ranges(&input.ranges) {
            return false;
        }
        if !only_gained_columns(input.world, self.chunk_revision) {
            return false;
        }
        self.chunk_revision = input.world.chunks.membership_revision();
        true
    }
    pub(super) fn remember(&mut self, ranges: Ranges<'_>, world: &World) {
        self.exhausted = true;
        self.unchecked = false;
        self.center = ranges.center;
        self.radius = ranges.radius;
        self.extra.clear();
        self.extra.extend_from_slice(ranges.extra);
        self.forced.clone_from(ranges.forced);
        self.band = ranges.band.copied();
        self.chunk_revision = world.chunks.membership_revision();
    }
    pub(super) fn shrink_to_fit(&mut self) {
        if self.exhausted {
            self.plan.clear();
            self.next = 0;
        }
        self.plan.shrink_to_fit();
        self.extra.shrink_to_fit();
        self.forced.shrink_to_fit();
    }
}
/// Whether the chunk map lost no column since `revision`.
pub(super) fn only_gained_columns(world: &World, revision: u64) -> bool {
    revision == world.chunks.membership_revision()
        || world
            .chunks
            .deltas_since(revision)
            .is_some_and(|mut changes| {
                changes.all(|(_, change)| {
                    matches!(
                        change,
                        ChunkMembershipDelta::Added(_) | ChunkMembershipDelta::Returned(_)
                    )
                })
            })
}
pub(super) struct GenerationInputs<'a> {
    pub(super) ranges: Ranges<'a>,
    pub(super) world: &'a World,
    pub(super) generating: &'a FxHashSet<(i32, i32)>,
    /// Columns whose generation failed: wanted, but not asked for again while
    /// the area or a forced chunk's ring asks for them (the sweep drops the
    /// mark).
    pub(super) failed: &'a FxHashSet<(i32, i32)>,
    pub(super) protos: &'a FxHashMap<(i32, i32), Option<Proto>>,
    pub(super) finishing: &'a FxHashSet<(i32, i32)>,
    pub(super) decorates: bool,
    pub(super) remote: bool,
    pub(super) lent: Option<&'a FxHashSet<(i32, i32)>>,
    /// [`Streaming::foreign`], when it holds any.
    pub(super) foreign: Option<&'a FxHashSet<(i32, i32)>>,
}
impl GenerationScan {
    /// None means the scan was skipped; Some preserves the original candidate
    /// ordering and bounded batch, including an empty exhausted scan.
    pub(super) fn candidates(
        &mut self,
        input: GenerationInputs<'_>,
        capacity: usize,
    ) -> Option<Vec<(i64, i32, i32)>> {
        // Generation (load or proto), closest first, bounded in flight.
        if input.remote || input.generating.len() >= capacity {
            return None;
        }
        if self.unchanged(&input.ranges, input.world) {
            debug_assert!(
                !std::mem::take(&mut self.unchecked) || Self::missing_columns(&input).is_empty(),
                "a missing column was not asked for"
            );
            return None;
        }
        let missing = |&(_, x, z): &(i64, i32, i32)| {
            !input.world.chunks.contains_key(&(x, z))
                && !input.lent.is_some_and(|l| l.contains(&(x, z)))
                && !input.foreign.is_some_and(|f| f.contains(&(x, z)))
                && !input.generating.contains(&(x, z))
                && !input.failed.contains(&(x, z))
                && !input.protos.contains_key(&(x, z))
                && !input.finishing.contains(&(x, z))
        };
        if self.plan_holds(&input) {
            while self.next < self.plan.len() && !missing(&self.plan[self.next]) {
                self.next += 1;
            }
            let room = capacity - input.generating.len();
            let batch: Vec<_> = self.plan[self.next..]
                .iter()
                .filter(|c| missing(c))
                .take(room)
                .copied()
                .collect();
            // Past the plan's end, the full scan below decides whether
            // anything is left (and remembers when nothing is).
            if !batch.is_empty() {
                self.exhausted = false;
                return Some(batch);
            }
        }
        let mut wanted = Self::missing_columns(&input);
        let ranges = Ranges {
            center: input.ranges.center,
            radius: input.ranges.radius,
            extra: input.ranges.extra,
            forced: input.ranges.forced,
            cover: input.ranges.cover,
            forced_cover: None,
            band: input.ranges.band,
            alias: input.ranges.alias,
        };
        self.remember(ranges, input.world);
        if wanted.is_empty() {
            self.plan_basis = None;
        } else {
            // A bounded batch may leave candidates behind: the next calls
            // take them from the plan as capacity opens.
            self.exhausted = false;
            self.plan_basis = Some(input.decorates);
        }
        self.plan.clear();
        self.plan.extend_from_slice(&wanted);
        self.next = 0;
        wanted.truncate(capacity - input.generating.len());
        Some(wanted)
    }
    /// Every column the areas want that nothing holds, in the order they are asked for.
    pub(super) fn missing_columns(input: &GenerationInputs<'_>) -> Vec<(i64, i32, i32)> {
        let (margin, reach) = Ranges::margins(input.decorates);
        let mut wanted = Vec::new();
        // Each area's square of columns, as one run per row. Players'
        // areas overlap (a server's players often stand together), so
        // the runs of a row are merged and each column is looked at once.
        let mut runs: Vec<(i32, i32, i32)> = Vec::new();
        for (center, radius) in (input.ranges.radius >= 0)
            .then_some((input.ranges.center, input.ranges.radius))
            .into_iter()
            .chain(input.ranges.extra.iter().copied())
        {
            let r = radius + margin.max(reach + 1);
            runs.extend((center.1 - r..=center.1 + r).map(|z| (z, center.0 - r, center.0 + r)));
        }
        if let Some(band) = input.ranges.band {
            let r = margin.max(reach + 1);
            runs.extend((band.z0 - r..=band.z1 + r).map(|z| (z, band.x0 - r, band.x1 + r)));
        }
        runs.sort_unstable();
        let mut runs = runs.into_iter().peekable();
        while let Some((z, x0, mut x1)) = runs.next() {
            while let Some((_, _, next_x1)) =
                runs.next_if(|&(nz, nx0, _)| nz == z && nx0 <= x1.saturating_add(1))
            {
                x1 = x1.max(next_x1);
            }
            for x in x0..=x1 {
                let (x, z) = input.ranges.stored(x, z);
                if !input.ranges.requested(x, z, input.decorates)
                    || input.world.chunks.contains_key(&(x, z))
                    || input.lent.is_some_and(|l| l.contains(&(x, z)))
                    || input.foreign.is_some_and(|f| f.contains(&(x, z)))
                    || input.generating.contains(&(x, z))
                    || input.failed.contains(&(x, z))
                    || input.protos.contains_key(&(x, z))
                    || input.finishing.contains(&(x, z))
                {
                    continue;
                }
                wanted.push((input.ranges.job_priority(x, z), x, z));
            }
        }
        // Forced chunks and their generation neighbourhood: the ring that
        // is decorated (or finished, without decoration) and the one its
        // 3x3 needs.
        let reach = if input.decorates {
            FORCED_TERRAIN_RING
        } else {
            FORCED_FEATURES_RING
        };
        for &(fx, fz) in input.ranges.forced {
            for dz in -reach..=reach {
                for dx in -reach..=reach {
                    let (x, z) = input.ranges.stored(fx + dx, fz + dz);
                    // As in the sweep above: a failed generation is one
                    // attempt until the sweep drops its mark (neither the
                    // area nor any forced chunk's ring asks for the
                    // column), not one per scan.
                    if input.world.chunks.contains_key(&(x, z))
                        || input.lent.is_some_and(|l| l.contains(&(x, z)))
                        || input.foreign.is_some_and(|f| f.contains(&(x, z)))
                        || input.generating.contains(&(x, z))
                        || input.failed.contains(&(x, z))
                        || input.protos.contains_key(&(x, z))
                        || input.finishing.contains(&(x, z))
                    {
                        continue;
                    }
                    wanted.push((input.ranges.job_priority(x, z), x, z));
                }
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        wanted
    }
}
