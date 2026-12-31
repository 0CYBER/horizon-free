//! Which proto chunks an update has to look at while a pregeneration band is held: those whose
//! finishing or decoration a change since the last look may have made possible.
use super::{
    Band, ChunkMembershipDelta, DecorationWait, FxHashMap, FxHashSet, Proto, Ranges, Streaming,
    World,
};
use std::collections::HashSet;

type Key = (i32, i32);

/// A proto chunk back from a job: the chunks whose 3x3 it is in.
pub(super) const RETURNED: i32 = 1;
/// A chunk that is decorated now: the chunks it held back (`DecorationOrder::blocked`).
pub(super) const DECORATED: i32 = 2;
/// A chunk that can never be a proto again: the chunks held back by one it is beside.
pub(super) const LOST: i32 = 3;

/// The columns to look at. Only a level with a pregeneration band and all its ground to itself
/// keeps track; for every other one, and after each change not followed here (the areas, a
/// column that left, a dropped proto), an update looks at every proto chunk, as it did.
#[derive(Default)]
pub(super) struct ReadyColumns {
    tracking: bool,
    /// Only `columns` need a look. False: every proto chunk does.
    narrowed: bool,
    columns: FxHashSet<Key>,
    center: Key,
    radius: i32,
    extra: Vec<(Key, i32)>,
    forced: HashSet<Key>,
    band: Option<Band>,
    chunk_revision: u64,
}

impl ReadyColumns {
    /// The next update looks at every proto chunk.
    pub(super) fn reset(&mut self) {
        self.narrowed = false;
        self.columns.clear();
    }
    /// Look again at the columns within `reach` of `key`, where something changed.
    pub(super) fn touch(&mut self, (x, z): Key, reach: i32) {
        if !self.narrowed {
            return;
        }
        for dz in -reach..=reach {
            self.columns
                .extend((-reach..=reach).map(|dx| (x + dx, z + dz)));
        }
    }
    /// Look again at `column` itself: this update had no room for it.
    pub(super) fn keep(&mut self, column: Key) {
        if self.narrowed {
            self.columns.insert(column);
        }
    }
    /// The columns to look at, or None for every proto chunk.
    pub(super) fn columns(&self) -> Option<&FxHashSet<Key>> {
        self.narrowed.then_some(&self.columns)
    }
    /// Every column to look at was looked at for finishing and for decoration.
    pub(super) fn looked_at(&mut self) {
        self.narrowed = self.tracking;
        self.columns.clear();
    }
    /// Take in what changed outside the streamer: the areas, and the columns that came into the
    /// chunk map or left it.
    fn follow(&mut self, ranges: &Ranges<'_>, world: &World, saves_beside_final: bool) {
        let same = self.tracking
            && self.center == ranges.center
            && self.radius == ranges.radius
            && self.band.as_ref() == ranges.band
            && self.extra == ranges.extra
            && self.forced == *ranges.forced;
        let revision = world.chunks.membership_revision();
        let since = std::mem::replace(&mut self.chunk_revision, revision);
        if !same {
            self.tracking = true;
            self.center = ranges.center;
            self.radius = ranges.radius;
            self.band = ranges.band.copied();
            self.extra.clear();
            self.extra.extend_from_slice(ranges.extra);
            self.forced.clone_from(ranges.forced);
            self.reset();
            return;
        }
        if !self.narrowed || since == revision {
            return;
        }
        let Some(changes) = world.chunks.deltas_since(since) else {
            self.reset();
            return;
        };
        // Beside a final chunk a generator that decorates there still waits as before.
        let reach = if saves_beside_final { DECORATED } else { LOST };
        for (_, change) in changes {
            match change {
                ChunkMembershipDelta::Added(key) | ChunkMembershipDelta::Returned(key) => {
                    self.touch(key, reach)
                }
                ChunkMembershipDelta::Removed(_) | ChunkMembershipDelta::Reset => {
                    self.reset();
                    return;
                }
            }
        }
    }
    fn stop(&mut self) {
        if self.tracking {
            *self = Self::default();
        }
    }
}

/// The proto chunks in `protos` that are not checked out, of `columns` when only those matter.
pub(super) fn present_protos<'a>(
    protos: &'a FxHashMap<Key, Option<Proto>>,
    columns: Option<&'a FxHashSet<Key>>,
) -> impl Iterator<Item = Key> + 'a {
    let every = columns.is_none().then(|| {
        protos
            .iter()
            .filter(|(_, proto)| proto.is_some())
            .map(|(&key, _)| key)
    });
    let some = columns.map(|columns| {
        columns
            .iter()
            .copied()
            .filter(|key| matches!(protos.get(key), Some(Some(_))))
    });
    every
        .into_iter()
        .flatten()
        .chain(some.into_iter().flatten())
}

impl Streaming {
    /// Bring `ready` up to date before an update looks at it.
    pub(super) fn follow_ready_columns(&mut self, world: &World) {
        let tracked = self.band.is_some()
            && self.own.is_none()
            && self.lent.is_none()
            && !self.alias.is_some();
        if !tracked {
            self.ready.stop();
            return;
        }
        let mut ready = std::mem::take(&mut self.ready);
        ready.follow(&self.ranges(), world, self.saves_beside_final);
        self.ready = ready;
    }
    /// Whether the proto chunk (x, z) can be finished: wanted, and its neighbourhood decorated.
    pub(super) fn finishable(&self, ranges: &Ranges<'_>, world: &World, (x, z): Key) -> bool {
        ranges.in_range(x, z, 1)
            && !world.chunks.contains_key(&(x, z))
            && !self.finishing.contains(&(x, z))
            && self.owns(x, z)
            && (-1..=1).all(|dz| {
                (-1..=1).all(|dx| {
                    self.decorated
                        .contains(&world.chunks.canonical((x + dx, z + dz)))
                        || world.chunks.contains_key(&(x + dx, z + dz))
                })
            })
    }
    /// Every chunk that can be finished is one this update looks at.
    pub(super) fn finds_every_finishable(&self, world: &World) -> bool {
        let Some(columns) = self.ready.columns() else {
            return true;
        };
        let ranges = self.ranges();
        present_protos(&self.protos, None)
            .all(|key| columns.contains(&key) || !self.finishable(&ranges, world, key))
    }
    pub(super) fn decoration_wait<'a>(
        &'a self,
        ranges: &'a Ranges<'a>,
        world: &'a World,
    ) -> DecorationWait<'a> {
        DecorationWait {
            ranges,
            world,
            decorated: &self.decorated,
            protos: &self.protos,
            generating: &self.generating,
            failed: &self.failed,
            saves_beside_final: self.saves_beside_final,
        }
    }
    /// Every chunk that could be decorated now and was not is one the next update looks at.
    pub(super) fn leaves_no_decoration_behind(&self, world: &World) -> bool {
        let Some(columns) = self.ready.columns() else {
            return true;
        };
        let ranges = self.ranges();
        let wait = self.decoration_wait(&ranges, world);
        let is_held_back = |(x, z): Key| {
            self.decoration_order.rank(x, z).is_some()
                && self
                    .decoration_order
                    .blocked(x, z, |x, z| wait.waits_for(x, z))
        };
        let misses_a_neighbour = |(x, z): Key| {
            (-1..=1).any(|dz| {
                (-1..=1).any(|dx| {
                    let key = (x + dx, z + dz);
                    self.decorating_finals.contains(&key)
                        || !(world.chunks.contains_key(&key)
                            || matches!(self.protos.get(&key), Some(Some(_))))
                })
            })
        };
        !self.decorates
            || present_protos(&self.protos, None).all(|key| {
                columns.contains(&key)
                    || !wait.wants(key.0, key.1)
                    || is_held_back(key)
                    || misses_a_neighbour(key)
            })
    }
}
