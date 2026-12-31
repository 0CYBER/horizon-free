//! Deferred inter-mob collision pushes (`PendingPushes`, `take_mob_pushes`, `apply_mob_pushes`).
use super::{Mob, MobEvent, Who};
use horizon_core::geometry::Vec3;

/// `Entity.push` on other mobs acts at once in vanilla: a mob ticking later
/// moves with it this tick. Takes the `Push` events aimed at mobs out of
/// `events[from..]` into `pending`, which the caller adds to each mob's
/// velocity before its tick (and to every mob once all have ticked). The
/// other events keep their order.
pub fn take_mob_pushes(events: &mut Vec<MobEvent>, from: usize, pending: &mut PendingPushes) {
    // One pass: a crowd's tick holds a push per neighbour, and removing each
    // in place would shift the rest every time.
    let mut kept = from;
    for i in from..events.len() {
        if let MobEvent::Push {
            target: Who::Mob(id),
            velocity,
        } = events[i]
        {
            pending.push(id, Vec3::new(velocity[0], velocity[1], velocity[2]));
        } else {
            events.swap(kept, i);
            kept += 1;
        }
    }
    events.truncate(kept);
}

/// Pushes waiting for their mob's tick: each mob's in push order, chained through one list, so
/// a crowd pushing each other neither scans the whole list for each mob nor allocates per mob.
#[derive(Clone, Default)]
pub struct PendingPushes {
    /// The first and last place in `pushes` of each mob that has any.
    pub(super) ends: crate::fast_hash::FxHashMap<u32, (u32, u32)>,
    /// Every push, with the place of the same mob's next one.
    pushes: Vec<(Vec3, u32)>,
}
impl PendingPushes {
    /// The end of a mob's chain.
    const NONE: u32 = u32::MAX;
    /// `other`'s pushes after these, each mob's in their order.
    pub fn append(&mut self, other: PendingPushes) {
        for (&id, &(first, _)) in &other.ends {
            for v in other.chain(first) {
                self.push(id, v);
            }
        }
    }
    /// Drop every queued push, keeping the allocations for the next tick's
    /// pushes (a `Default` here would free them per tick).
    pub fn clear(&mut self) {
        self.ends.clear();
        self.pushes.clear();
    }
    /// Whether every queued push has been consumed or retired with its target.
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
    /// The pushes from place `at` on, of the mob they are for.
    pub(super) fn chain(&self, mut at: u32) -> impl Iterator<Item = Vec3> + '_ {
        std::iter::from_fn(move || {
            let &(v, next) = self.pushes.get(at as usize)?;
            at = next;
            Some(v)
        })
    }
    /// At a full-host boundary, expose queued velocities without walking
    /// every mob in the level. Retain pushes whose target isn't in this pass.
    pub fn apply_indexed(
        &mut self,
        mobs: &mut crate::join_seq::JoinList<Mob>,
        mut locate: impl FnMut(u32) -> Option<usize>,
        mut updated: impl FnMut(&Mob),
    ) {
        let mut ends = std::mem::take(&mut self.ends);
        ends.retain(|&id, &mut (first, _)| {
            let Some(i) = locate(id) else { return true };
            let mob = &mut mobs[i];
            for v in self.chain(first) {
                apply_push(mob, v);
            }
            updated(mob);
            false
        });
        self.ends = ends;
    }
    /// Whether any queued push targets mob `id`.
    pub fn has_for(&self, id: u32) -> bool {
        self.ends.contains_key(&id)
    }
    pub fn push(&mut self, id: u32, v: Vec3) {
        if self.ends.is_empty() {
            // Only applied pushes are left.
            self.pushes.clear();
        }
        let at = self.pushes.len() as u32;
        self.pushes.push((v, Self::NONE));
        match self.ends.entry(id) {
            std::collections::hash_map::Entry::Occupied(mut ends) => {
                let (_, last) = ends.get_mut();
                self.pushes[*last as usize].1 = at;
                *last = at;
            }
            std::collections::hash_map::Entry::Vacant(ends) => {
                ends.insert((at, at));
            }
        }
    }
}

pub fn apply_mob_pushes(m: &mut Mob, pending: &mut PendingPushes) {
    if let Some((first, _)) = pending.ends.remove(&m.id) {
        for v in pending.chain(first) {
            apply_push(m, v);
        }
    }
}

fn apply_push(m: &mut Mob, v: Vec3) {
    // Entity.push(x, y, z) sets needsSync.
    m.velocity = Vec3::new(m.velocity.x + v.x, m.velocity.y + v.y, m.velocity.z + v.z);
    m.needs_sync = true;
}
