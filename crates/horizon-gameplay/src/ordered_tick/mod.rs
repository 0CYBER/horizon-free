//! Ordered entity ticking: ticks items, experience orbs, primed TNT and falling
//! blocks in the order they joined the level, between the other kinds' batches
//! (`ServerLevel.tick` / `EntityTickList`).
use horizon_client::{
    entities::{ObstacleGrid, OrbMove},
    fast_hash::FxHashMap,
    join_seq::JoinSeq,
    random_source,
};
use horizon_core::{geometry::Vec3, random::RandomSource as _};
use std::collections::HashSet;

/// The batches of the other kinds, in the order they tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Batch {
    /// The stands tick at this batch, except the ones an earlier shulker
    /// can reach, which tick after the mobs instead, behind its lid push.
    ArmorStands,
    Boats,
    Carts,
    Tridents,
    Rockets,
    Mobs,
    Projectiles,
    /// The general rows tick last of the kinds.
    General,
}

impl Batch {
    pub const COUNT: usize = 8;
}

/// An entity family interleaved in join order by the ordered tick walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pending {
    Orb,
    Tnt,
    Falling,
    Unsimulated,
}

/// Changes to one level's `EntityTickList` after the entities join.
#[derive(Default, Clone)]
pub struct TickRestarts {
    /// The entities (by join number) in chunks that do not tick entities,
    /// with when they were first found there: they are out of the tick list
    /// until their chunk ticks (`onTickingEnd`).
    pub idle: FxHashMap<JoinSeq, u64>,
    /// Counts the entities found idle, in the order they were.
    pub idle_clock: u64,
    /// The entities that started ticking again since they joined, by join
    /// number: `EntityTickList.add` put them at the end of the tick order,
    /// at this number.
    pub restarted: FxHashMap<JoinSeq, JoinSeq>,
}

impl TickRestarts {
    /// `onTickingEnd`: the entity that joined as `join` is in a chunk that
    /// does not tick entities, out of the tick order until it ticks again.
    pub fn went_idle(&mut self, join: JoinSeq) {
        if !self.idle.contains_key(&join) {
            self.idle_clock += 1;
            self.idle.insert(join, self.idle_clock);
        }
    }

    /// `PersistentEntitySectionManager.startTicking`: wake any idle entity whose
    /// chunk now ticks entities, placing it at the end of the tick order while
    /// preserving the order it went idle in, and prune removed restarted entries.
    pub fn restart_woken(
        &mut self,
        position: impl Fn(JoinSeq) -> Option<Vec3>,
        entity_ticking: impl Fn(i32, i32) -> bool,
    ) {
        if self.idle.is_empty() && self.restarted.is_empty() {
            return;
        }
        let idle = std::mem::take(&mut self.idle);
        let mut woken = Vec::new();
        for (join, since) in idle {
            match position(join) {
                Some(at) if entity_ticking(at.x.floor() as i32, at.z.floor() as i32) => {
                    woken.push((since, join));
                }
                Some(_) => {
                    self.idle.insert(join, since);
                }
                None => {}
            }
        }
        woken.sort_unstable();
        for (_, join) in woken {
            self.restarted.insert(join, JoinSeq::restart());
        }
        let gone: Vec<JoinSeq> = self
            .restarted
            .keys()
            .copied()
            .filter(|&join| position(join).is_none())
            .collect();
        for join in gone {
            self.restarted.remove(&join);
        }
    }
}

/// Progress through one level's ordered entity turns.
#[derive(Clone)]
pub struct OrderedTicks<I, U> {
    /// Joins at or above this started after the tick began; they tick next tick.
    pub born: JoinSeq,
    /// The last join number ticked, if any: later ones are still to come.
    pub done: Option<JoinSeq>,
    /// Joins below this have had their spawn packet; the ones above joined
    /// since (a summoned falling block, a lit TNT) and tick after it goes out.
    pub announced: JoinSeq,
    /// For each batch of another kind, in tick order (see [`Batch`]): the
    /// lowest join number among it and every batch after it.
    suffix_min: [JoinSeq; Batch::COUNT],
    /// The earliest waiting armor stand's join this tick, or [`JoinSeq::MAX`]
    /// when none waits. Projectiles at or after it tick after those stands.
    late_stand_cut: Option<JoinSeq>,
    /// Adjacent item turns share the level's merge index and movements.
    pub items: I,
    /// The orbs' lava random, made on first use.
    pub lava_random: Option<horizon_core::random::LegacyRandom>,
    pub unsimulated: Option<U>,
    /// Scratch schedule reused by each ordered pass in a level tick.
    pub pending_buf: Vec<(JoinSeq, Pending, JoinSeq)>,
    /// The level's entities out of the tick order or back in it at its end.
    pub restarts: TickRestarts,
    /// The falling blocks (id, join) that ended a tick still falling with a part listening to
    /// `falling_tick`, delivered after the pass.
    pub falling_ticked: Vec<(u32, JoinSeq)>,
    /// Unridden minecarts that joined after an entity of a later batch.
    pub deferred_carts: Vec<(JoinSeq, u32)>,
}

impl<I: Default, U> Default for OrderedTicks<I, U> {
    fn default() -> Self {
        Self {
            born: JoinSeq::default(),
            done: None,
            announced: JoinSeq::default(),
            suffix_min: [JoinSeq::default(); Batch::COUNT],
            late_stand_cut: None,
            items: I::default(),
            lava_random: None,
            unsimulated: None,
            pending_buf: Vec::new(),
            restarts: TickRestarts::default(),
            falling_ticked: Vec::new(),
            deferred_carts: Vec::new(),
        }
    }
}

impl<I, U> OrderedTicks<I, U> {
    /// Where the entity that joined as `join` is in the tick order: where it
    /// joined, or where it last started ticking again.
    pub fn tick_key(&self, join: JoinSeq) -> JoinSeq {
        self.restarts.restarted.get(&join).copied().unwrap_or(join)
    }

    /// The stands an earlier shulker reaches tick after the mobs.
    pub fn hold_after_late_stands(&mut self, joins: &HashSet<JoinSeq>) {
        if let Some(join) = joins.iter().copied().min() {
            self.late_stand_cut = Some(join);
            let slot = &mut self.suffix_min[Batch::Projectiles as usize];
            *slot = (*slot).min(join);
        }
    }

    /// The earliest waiting armor stand's join this tick, or [`JoinSeq::MAX`].
    pub fn late_stand_cut(&self) -> JoinSeq {
        self.late_stand_cut.unwrap_or(JoinSeq::MAX)
    }

    /// The earliest general row's join, or [`JoinSeq::MAX`] when none is due.
    pub fn general_min(&self) -> JoinSeq {
        self.suffix_min[Batch::General as usize]
    }

    /// Suffix minimum for `batch`.
    pub fn suffix_min(&self, batch: Batch) -> JoinSeq {
        self.suffix_min[batch as usize]
    }

    /// A later batch holds an entity that joined before `join`, so this
    /// vehicle must wait until that batch has ticked.
    pub fn blocked_by_later(&self, next: Batch, join: JoinSeq) -> bool {
        self.born != JoinSeq::UNJOINED && self.suffix_min[next as usize] < join
    }

    /// Whether an entity with join `entity_join` is due before `join` and has not ticked yet.
    pub fn is_due_before(&self, entity_join: JoinSeq, join: JoinSeq) -> bool {
        let key = self.tick_key(entity_join);
        key < join && key < self.born && self.done.is_none_or(|d| key > d)
    }

    /// Defer an unridden minecart that joined after an entity of a later batch.
    pub fn defer_cart(&mut self, join: JoinSeq, id: u32) {
        self.deferred_carts.push((join, id));
    }

    /// Treat every entity that has joined so far as already announced.
    pub fn announce_through(&mut self, join: JoinSeq) {
        self.announced = self.announced.max(join);
    }

    /// Reset per-tick progress while preserving scratch buffers, `announced`, and `restarts`.
    pub fn reset_for_tick(&mut self, born: JoinSeq, firsts: [Option<JoinSeq>; Batch::COUNT]) {
        self.born = born;
        self.done = None;
        self.suffix_min = compute_suffix_min(firsts);
        self.late_stand_cut = None;
        self.lava_random = None;
        self.unsimulated = None;
        self.falling_ticked.clear();
        self.deferred_carts.clear();
    }

    /// Draw the next float from the orbs' lazy lava random.
    pub fn next_orb_lava_float(&mut self) -> f32 {
        self.lava_random
            .get_or_insert_with(random_source::entity)
            .next_float()
    }

    /// Record `key` as the furthest join ticked so far.
    pub fn mark_done(&mut self, key: JoinSeq) {
        self.done = Some(self.done.map_or(key, |d| d.max(key)));
    }

    /// Offer an entity into `pending` if it belongs to this pass (`late` vs early)
    /// and falls before `cut` and `born`.
    pub fn offer_pending(
        &self,
        pending: &mut Vec<(JoinSeq, Pending, JoinSeq)>,
        join: JoinSeq,
        kind: Pending,
        cut: JoinSeq,
        late: bool,
    ) {
        let j = self.tick_key(join);
        let right_pass = match kind {
            Pending::Orb | Pending::Unsimulated => !late,
            _ => late == (j >= self.announced),
        };
        let wanted = (late || self.done.is_none_or(|d| j > d)) && j < cut && j < self.born;
        if right_pass && wanted {
            pending.push((j, kind, join));
        }
    }
}

/// Compute the suffix-minimum table across batches in tick order.
pub fn compute_suffix_min(firsts: [Option<JoinSeq>; Batch::COUNT]) -> [JoinSeq; Batch::COUNT] {
    let mut suffix_min = [JoinSeq::MAX; Batch::COUNT];
    let mut lowest = JoinSeq::MAX;
    for (slot, first) in suffix_min.iter_mut().zip(firsts).rev() {
        lowest = lowest.min(first.unwrap_or(JoinSeq::MAX));
        *slot = lowest;
    }
    suffix_min
}

/// Walk `parent` pointers to the root entity id, stopping on cycles.
pub fn root_with_parents(start: u32, parent: &impl Fn(u32) -> Option<u32>) -> u32 {
    let mut current = start;
    let mut steps = 0;
    while let Some(next) = parent(current) {
        if next == current || steps >= 64 {
            break;
        }
        current = next;
        steps += 1;
    }
    current
}

/// Apply fluid fall-distance updates when an orb's move was canceled (`step.skipped`).
pub fn apply_orb_skipped_move(orb: &mut horizon_client::entities::ExperienceOrb, step: &OrbMove) {
    if step.in_water {
        orb.fall_distance = 0.0;
    } else if step.in_lava && orb.ticks > 1 {
        orb.fall_distance *= 0.5;
    }
}

/// Host surface required to execute an ordered tick pass.
pub trait OrderedTickHost {
    type Error;
    type Round;
    type Followed;

    fn prepare_ordered_sizes(&mut self);
    fn take_unsimulated_round(&mut self, late: bool) -> Option<Self::Round>;
    fn put_unsimulated_round(&mut self, round: Option<Self::Round>);
    fn collect_pending(
        &mut self,
        cut: JoinSeq,
        late: bool,
        unsimulated_round: Option<&Self::Round>,
    ) -> Vec<(JoinSeq, Pending, JoinSeq)>;
    fn return_pending_buf(&mut self, pending: Vec<(JoinSeq, Pending, JoinSeq)>);
    fn start_tnt_falling_round(&mut self, needed: bool) -> Option<Self::Round>;
    fn finish_tnt_falling_round(&mut self, round: Self::Round);
    fn tick_items_before(&mut self, cut: JoinSeq, obstacles: &mut Option<ObstacleGrid>);
    fn flush_ordered_item_removals(&mut self);
    fn mark_ordered_done(&mut self, key: JoinSeq);
    fn tick_pending_tnt(
        &mut self,
        join: JoinSeq,
        round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<horizon_core::geometry::Aabb>,
    ) -> Result<(), Self::Error>;
    fn tick_pending_falling(
        &mut self,
        join: JoinSeq,
        next_falling: &mut usize,
        round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<horizon_core::geometry::Aabb>,
    ) -> (bool, Result<(), Self::Error>);
    fn tick_pending_orb(
        &mut self,
        join: JoinSeq,
        followed: &mut Option<Self::Followed>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<horizon_core::geometry::Aabb>,
    );
    fn tick_pending_unsimulated(
        &mut self,
        join: JoinSeq,
        unsimulated_round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
    );
    fn deliver_falling_ticks(&mut self);
    fn process_level_events(&mut self) -> Result<(), Self::Error>;
}

/// Core join-order dispatch loop shared by every ordered tick pass.
pub fn tick_in_join_order<H: OrderedTickHost + ?Sized>(
    host: &mut H,
    cut: JoinSeq,
    late: bool,
) -> Result<(), H::Error> {
    host.prepare_ordered_sizes();
    let mut first_error = None;
    let mut followed = None;
    let mut events = false;
    let mut unsimulated_round = host.take_unsimulated_round(late);
    let mut pending = host.collect_pending(cut, late, unsimulated_round.as_ref());
    pending.sort_unstable_by_key(|&(j, _, _)| j);
    let has_tnt_or_falling = pending
        .iter()
        .any(|&(_, kind, _)| matches!(kind, Pending::Tnt | Pending::Falling));
    let mut round = host.start_tnt_falling_round(has_tnt_or_falling);
    let mut obstacles: Option<ObstacleGrid> = None;
    let mut nearby = Vec::new();
    let mut next_falling = 0;
    for (key, kind, join) in pending.drain(..) {
        if !late {
            host.tick_items_before(key, &mut obstacles);
        }
        host.mark_ordered_done(key);
        match kind {
            Pending::Tnt => {
                if let Err(e) =
                    host.tick_pending_tnt(join, round.as_mut(), &mut obstacles, &mut nearby)
                {
                    first_error.get_or_insert(e);
                }
            }
            Pending::Falling => {
                let (had_events, res) = host.tick_pending_falling(
                    join,
                    &mut next_falling,
                    round.as_mut(),
                    &mut obstacles,
                    &mut nearby,
                );
                events |= had_events;
                if let Err(e) = res {
                    first_error.get_or_insert(e);
                }
            }
            Pending::Orb => {
                host.tick_pending_orb(join, &mut followed, &mut obstacles, &mut nearby);
            }
            Pending::Unsimulated => {
                host.tick_pending_unsimulated(join, unsimulated_round.as_mut(), &mut obstacles);
            }
        }
    }
    if !late {
        host.tick_items_before(cut, &mut obstacles);
        host.flush_ordered_item_removals();
    }
    host.put_unsimulated_round(unsimulated_round);
    if let Some(r) = round {
        host.finish_tnt_falling_round(r);
    }
    host.return_pending_buf(pending);
    host.deliver_falling_ticks();
    if events && let Err(e) = host.process_level_events() {
        first_error.get_or_insert(e);
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests;
