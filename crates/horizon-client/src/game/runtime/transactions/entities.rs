//! Entities a transaction adds and removes (arismoko/horizon#796). An abort takes out every entity that joined
//! since the transaction opened, with its attachment map, residency and saved memory, and tells
//! no one. A removal inside one only marks the entity, whose handle reads stale at once; the root
//! commit removes it as a removal outside one does, and an abort unmarks it. While one is open in
//! the level the game is in, mods hear of joins and leaves at the root commit only (the joins, in
//! the order the entities were added, before the removals' effects), and an abort tells them
//! nothing. Construction (`entity_constructing`, a mob's finalize) stays at the spawn
//! call. A transaction journals the level it was opened in only: another level's spawns, removals
//! and anonymous records (a command run `in` it) are told and kept at once, and an abort leaves them.
//! While a root commit tells, whatever its listeners ask for waits behind it (`Committing`).
//!
//! Join numbers, not ids, name what a transaction added: every kind takes one as it is put in its
//! list, the kinds whose id comes late too, so an aborted spawn just burns its id. Bolts and
//! thrown potions have none and are kept by their lists' lengths. A traveller that arrived from
//! another level inside the transaction is left where it arrived: travel is not journaled.
use super::super::{Dim, Game, commands::Target};
use super::Level;
use horizon_client::join_seq::{JoinSeq, Joined as _};
use mod_api::EntityRef;
use std::collections::{HashMap, HashSet};

/// A raw record of `persist.anon` (kind and position bits) as it was: what an aborted spawn
/// puts back.
pub(in crate::game) type KeptAnon = (
    (String, [u64; 3]),
    Option<(horizon_core::geometry::Vec3, horizon_core::nbt::Tag)>,
);

/// What a transaction did to entities, for its close.
#[derive(Default)]
pub(super) struct EntityJournal {
    /// Below the join number of every entity added in the transaction (`JoinSeq::upcoming` as
    /// it opened).
    mark: JoinSeq,
    /// How many bolts and thrown potions there were as it opened.
    bolts: usize,
    potions: usize,
    /// The travellers that arrived from another level, by the ids they arrived under.
    arrivals: HashSet<u32>,
    /// The removals asked for, in order: each runs at the root commit.
    removals: Vec<Removal>,
    /// Each mob's `removed` flag before the transaction first removed it.
    mob_removed: HashMap<u32, bool>,
    /// The join and leave announcements held for the root commit, in order.
    announcements: Vec<Announcement>,
    /// Each raw record a spawn wrote over in `persist.anon` (by kind and position: an end
    /// crystal standing there keeps its own there), as it was before the first such spawn.
    anon: Vec<KeptAnon>,
}

/// A removal waiting for the root commit.
enum Removal {
    /// The mob is marked already; a killed one's effects that act on removal wait.
    Mob {
        id: u32,
        killed: bool,
    },
    Other(EntityRef),
}

/// What mods are told of entities joining and leaving, held while a transaction is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum Announcement {
    /// `native_joins_flush` of the entities that joined through `through`, as the caller said
    /// whether they came with a chunk.
    Joins {
        loaded_from_disk: bool,
        through: JoinSeq,
    },
    /// `native_entity_left`.
    Left(u32),
    /// `native_leaves_flush`.
    Leaves,
}

/// One place in a commit's queue.
enum Step {
    Tell(Announcement),
    /// The removals of a transaction, run once its joins are told.
    Remove(Vec<Removal>),
}

impl Step {
    /// A journal's steps: its joins, then its removals, then the rest of what it held.
    fn of(announcements: Vec<Announcement>, removals: Vec<Removal>) -> Vec<Step> {
        let (joins, rest): (Vec<_>, Vec<_>) = (announcements.into_iter())
            .partition(|announcement| matches!(announcement, Announcement::Joins { .. }));
        let steps = joins.into_iter().map(Step::Tell);
        let steps = steps.chain([Step::Remove(removals)]);
        steps.chain(rest.into_iter().map(Step::Tell)).collect()
    }
}

/// A root commit telling its joins and leaves, kept in `OpenTransactions` while it does. Whatever
/// a listener of the commit asks for meanwhile (a spawn, a removal, a transaction of its own) is
/// queued behind what is being told, so no flush a listener starts sees the commit's
/// half-told batches: the entities the transaction added and removed are never announced,
/// and each batch keeps its `loaded_from_disk` and bound.
pub(super) struct Committing {
    dimension: Dim,
    /// The entities the transaction added and removed: never told to join.
    removed: Vec<u32>,
    /// What is left to tell, in the order it was asked for: the transaction's own
    /// announcements, then those the listeners ask for. Entries stay, so an index is a place.
    queue: Vec<Step>,
    /// The entity whose removal is running: it reads as present until it has run, as it does
    /// outside a transaction.
    removing: Option<u32>,
}

/// Takes the commit it pushed, and any a listener's left, off the stack when it ends, however
/// it ends.
struct Telling<'a, 'g> {
    game: &'a mut Game<'g>,
    /// The stack's length before the commit was pushed: its place.
    frame: usize,
}

impl Drop for Telling<'_, '_> {
    fn drop(&mut self) {
        self.game.transactions.committing.truncate(self.frame);
    }
}

/// The innermost commit being told in `dimension`: a listener's commit in another level sits
/// above it on the stack and must not hide it.
fn committing_in(commits: &mut [Committing], dimension: Dim) -> Option<&mut Committing> {
    commits
        .iter_mut()
        .rev()
        .find(|commit| commit.dimension == dimension)
}

/// The innermost open transaction of `dimension`: it journals what happens in that level only,
/// whatever other levels' transactions are open inside it (a command run `in` another level can
/// open one). What happens in a level with none open (a command run `in` it from another
/// level's transaction) is not journaled.
pub(super) fn open_in(transactions: &mut [Level], dimension: Dim) -> Option<&mut Level> {
    transactions
        .iter_mut()
        .rev()
        .find(|level| level.dimension == Some(dimension))
}

impl EntityJournal {
    /// A nested commit: the parent's mark is earlier and stays.
    pub(super) fn merge(&mut self, child: Self) {
        self.arrivals.extend(child.arrivals);
        self.removals.extend(child.removals);
        for (id, was) in child.mob_removed {
            self.mob_removed.entry(id).or_insert(was);
        }
        for kept in child.anon {
            self.keep_anon(kept);
        }
        for announcement in child.announcements {
            self.announce(announcement);
        }
    }
    /// A nested abort: its arrivals stay out of the parent's abort too.
    pub(super) fn keep_arrivals(&mut self, arrivals: HashSet<u32>) {
        self.arrivals.extend(arrivals);
    }
    /// Keeps the first record each key had: a later spawn there wrote over this one's.
    fn keep_anon(&mut self, kept: KeptAnon) {
        if !self.anon.iter().any(|(key, _)| *key == kept.0) {
            self.anon.push(kept);
        }
    }
    fn announce(&mut self, announcement: Announcement) {
        match (self.announcements.last_mut(), announcement) {
            // One flush covers both when they were told alike.
            (
                Some(Announcement::Joins {
                    loaded_from_disk: held,
                    through: held_through,
                }),
                Announcement::Joins {
                    loaded_from_disk,
                    through,
                },
            ) if *held == loaded_from_disk => *held_through = (*held_through).max(through),
            (Some(last), announcement) if *last == announcement => {}
            _ => self.announcements.push(announcement),
        }
    }
}

impl Game<'_> {
    /// The journal a transaction opening now starts with.
    pub(super) fn entity_journal_open(&self) -> EntityJournal {
        EntityJournal {
            mark: JoinSeq::upcoming(),
            bolts: self.bolts.len(),
            potions: self.potions.thrown.len(),
            ..EntityJournal::default()
        }
    }
    /// Holds `announcement` for the root commit when a transaction is open in the level the game
    /// is in, or for the end of the commit being told in it: true when it waits.
    pub(in crate::game) fn hold_announcement(&mut self, announcement: Announcement) -> bool {
        let dim = self.dim;
        if let Some(level) = open_in(&mut self.transactions, dim) {
            level.lifetimes.announce(announcement);
            return true;
        }
        match committing_in(&mut self.transactions.committing, dim) {
            Some(commit) => {
                commit.queue.push(Step::Tell(announcement));
                true
            }
            None => false,
        }
    }
    /// The join number the joins held in the level in place reach: those entities were
    /// constructed when they were held.
    pub(in crate::game) fn held_joins_through(&self) -> JoinSeq {
        let dim = self.dim;
        let held = |announcement: &Announcement| match announcement {
            Announcement::Joins { through, .. } => Some(*through),
            _ => None,
        };
        let open = (self.transactions.iter())
            .filter(|level| level.dimension == Some(dim))
            .flat_map(|level| level.lifetimes.announcements.iter().filter_map(held));
        let told = (self.transactions.committing.iter())
            .filter(|commit| commit.dimension == dim)
            .flat_map(|commit| commit.queue.iter())
            .filter_map(|step| match step {
                Step::Tell(announcement) => held(announcement),
                Step::Remove(_) => None,
            });
        open.chain(told).max().unwrap_or_default()
    }
    /// A spawn wrote over `was` in `persist.anon` under `key`: an abort puts it back.
    pub(in crate::game) fn journal_anon(&mut self, kept: KeptAnon) {
        let dim = self.dim;
        if let Some(level) = open_in(&mut self.transactions, dim) {
            level.lifetimes.keep_anon(kept);
        }
    }
    /// Entity `id` arrived from another level: an abort leaves it where it is.
    pub(in crate::game) fn journal_arrival(&mut self, id: u32) {
        let dim = self.dim;
        if let Some(level) = open_in(&mut self.transactions, dim) {
            level.lifetimes.arrivals.insert(id);
        }
    }
    /// Whether an open transaction removes `target`, which reads as gone until it closes.
    pub(in crate::game) fn removal_pending(&self, target: &Target) -> bool {
        self.removal_pending_in(self.dim, target)
    }
    /// Whether no transaction is open and no root commit is being told, so
    /// [`Self::removal_pending_in`] answers false for every target.
    pub(in crate::game) fn no_removal_pending(&self) -> bool {
        self.transactions.is_empty() && self.transactions.committing.is_empty()
    }
    /// [`Self::removal_pending`] of the entity in `dimension`, parked or not: the transactions
    /// stay with the game when a level is swapped out.
    pub(in crate::game) fn removal_pending_in(&self, dimension: Dim, target: &Target) -> bool {
        let id = super::super::native_entities::target_id(*target);
        let open = self.transactions.iter().any(|level| {
            level.dimension == Some(dimension)
                && (level.lifetimes.removals.iter())
                    .any(|removal| matches!(removal, Removal::Other(e) if Some(e.id()) == id))
        });
        // A commit's removals wait for its joins to be told: its entities read as gone until then.
        open || (self.transactions.committing.iter()).any(|commit| {
            commit.dimension == dimension
                && id.is_some_and(|id| commit.removed.contains(&id) && commit.removing != Some(id))
        })
    }
    /// `entity_remove` of `target`, which `entity` names, inside a transaction: marked now and
    /// removed at the root commit. False, with nothing done, when none is open in this level.
    pub(in crate::game) fn journal_removal(
        &mut self,
        entity: EntityRef,
        target: Target,
        killed: bool,
    ) -> bool {
        let dim = self.dim;
        let Some(level) = open_in(&mut self.transactions, dim) else {
            return false;
        };
        match target {
            Target::Mob(id) => {
                for mob in self.mobs.iter_mut().filter(|m| m.id == id) {
                    level.lifetimes.mob_removed.entry(id).or_insert(mob.removed);
                    mob.removed = true;
                }
                level.lifetimes.removals.push(Removal::Mob { id, killed });
            }
            _ => level.lifetimes.removals.push(Removal::Other(entity)),
        }
        true
    }
    /// What `journal` left for the root commit: the joins it held, then its removals, in order,
    /// then the leaves it held. An entity added and removed in it is never announced, so it never
    /// leaves. What the listeners ask for meanwhile waits in the commit's queue and is told after
    /// it, in the order it was asked for; a transaction a listener commits tells through the
    /// running commit too.
    /// `effects` is what the root transaction's other deferred effects do (`root_commit`): it runs
    /// with the commit in place, so a join it causes waits behind the commit's own batches.
    pub(super) fn commit_entity_journal(
        &mut self,
        journal: EntityJournal,
        effects: impl FnOnce(&mut Self),
    ) {
        let removed: Vec<u32> = (journal.removals.iter())
            .map(|removal| match removal {
                Removal::Mob { id, .. } => *id,
                Removal::Other(entity) => entity.id(),
            })
            .collect();
        let dimension = self.dim;
        let steps = Step::of(journal.announcements, journal.removals);
        if let Some(commit) = committing_in(&mut self.transactions.committing, dimension) {
            commit.removed.extend(removed);
            commit.queue.extend(steps);
            effects(self);
            return;
        }
        let commit = Committing {
            dimension,
            removed,
            queue: steps,
            removing: None,
        };
        let frame = self.transactions.committing.len();
        self.transactions.committing.push(commit);
        let telling = Telling { game: self, frame };
        effects(telling.game);
        telling.game.tell_commit(frame);
    }
    /// The step `next` of the queue of the commit at `frame`, with the entities never to join. The
    /// removals of a step are taken when `run`, so they run once.
    fn commit_step(&mut self, frame: usize, next: usize, run: bool) -> Option<(Step, Vec<u32>)> {
        let commit = self.transactions.committing.get_mut(frame)?;
        let step = match commit.queue.get_mut(next)? {
            Step::Tell(announcement) => Step::Tell(*announcement),
            Step::Remove(removals) if run => Step::Remove(std::mem::take(removals)),
            Step::Remove(_) => Step::Remove(Vec::new()),
        };
        Some((step, commit.removed.clone()))
    }
    /// Tells the running commit's queue: every join first, as the queue grows with what the
    /// listeners ask for, then each step in order, the joins already told skipped.
    fn tell_commit(&mut self, frame: usize) {
        let mut next = 0;
        while let Some((step, removed)) = self.commit_step(frame, next, false) {
            next += 1;
            if let Step::Tell(Announcement::Joins {
                loaded_from_disk,
                through,
            }) = step
            {
                self.flush_joins(loaded_from_disk, 0, &removed, Some(through));
            }
        }
        let joined = next;
        let mut next = 0;
        while let Some((step, removed)) = self.commit_step(frame, next, true) {
            match step {
                Step::Tell(Announcement::Joins { .. }) if next < joined => {}
                Step::Tell(Announcement::Joins {
                    loaded_from_disk,
                    through,
                }) => {
                    self.flush_joins(loaded_from_disk, 0, &removed, Some(through));
                }
                Step::Tell(Announcement::Left(id)) => self.entity_left_now(id),
                Step::Tell(Announcement::Leaves) => {
                    self.native_removals_flush();
                    self.leaves_now();
                }
                Step::Remove(removals) => self.remove_committed(removals),
            }
            next += 1;
        }
    }
    /// Marks `id` as the entity being removed in the commit of the level in place; the mark it
    /// replaced.
    fn set_removing(&mut self, id: Option<u32>) -> Option<u32> {
        let dimension = self.dim;
        let commit = committing_in(&mut self.transactions.committing, dimension)?;
        std::mem::replace(&mut commit.removing, id)
    }
    /// Runs the removals a commit holds, as a removal outside a transaction does.
    fn remove_committed(&mut self, removals: Vec<Removal>) {
        for removal in removals {
            match removal {
                Removal::Mob { id, killed } => {
                    if killed {
                        self.mob_removal_effects(id);
                    }
                    // As `remove_mob_now` does outside a transaction: the leave is told at
                    // the removal, here the root commit's.
                    self.native_entity_left(id);
                }
                Removal::Other(entity) => {
                    // The commit lists the entity as removed until now, so the handle resolves
                    // only while it is marked as being removed. `remove_target_now` records the
                    // removal (`persist.removals`) before any callback runs: what a callback
                    // reads of the entity is "gone" whatever the mark. A callback may commit a
                    // transaction of its own, which marks and unmarks its removals: the mark
                    // this one set is put back as it was.
                    let outer = self.set_removing(Some(entity.id()));
                    if let Some(target) = self.native_entity_target(entity) {
                        self.remove_target_now(entity, target);
                    }
                    self.set_removing(outer);
                }
            }
        }
    }
    /// Undoes `journal`'s entity changes, after the rest of its transaction rolled back: the
    /// removed mobs back, the entities it added out. Its arrivals come back.
    pub(super) fn roll_back_entity_journal(&mut self, journal: EntityJournal) -> HashSet<u32> {
        for (id, was) in journal.mob_removed {
            for mob in self.mobs.iter_mut().filter(|m| m.id == id) {
                mob.removed = was;
            }
        }
        self.bolts.truncate(journal.bolts);
        self.potions.thrown.truncate(journal.potions);
        // One load when nothing joined anywhere since the transaction opened.
        if JoinSeq::latest() >= journal.mark {
            self.discard_joined_since(journal.mark, &journal.arrivals);
        }
        // After the discard: forgetting an aborted entity reads nothing keyed by position.
        for kept in journal.anon {
            self.persist.put_back_anon(kept);
        }
        journal.arrivals
    }
    /// Takes every entity that joined at `mark` or later out of its list, but the `arrivals`,
    /// with no hook (as a join a mod cancels), and forgets what was kept of it.
    fn discard_joined_since(&mut self, mark: JoinSeq, arrivals: &HashSet<u32>) {
        use super::super::entity::{Entity as _, with_entity};
        let added = |id: u32, join: JoinSeq| join >= mark && !arrivals.contains(&id);
        let mut gone = Vec::new();
        for handle in self.entity_handles_rev() {
            let (id, join) = with_entity!(self, handle, e => (e.id(), e.join_seq()));
            if added(id, join) {
                self.discard_entity(handle);
                gone.push(id);
            }
        }
        macro_rules! apart {
            ($($list:expr),* $(,)?) => {$(
                $list.retain(|e| {
                    let out = added(e.id, e.join_seq());
                    if out {
                        gone.push(e.id);
                    }
                    !out
                });
            )*};
        }
        apart!(
            self.crystals,
            self.cushions,
            self.paintings,
            self.item_frames,
            self.others,
            self.breath_clouds,
            self.fangs.list,
            self.ominous_spawners,
            self.resident_entities.knots,
        );
        if let Some(id) = (self.dragon.as_ref())
            .filter(|dragon| added(dragon.id, dragon.join_seq()))
            .map(|dragon| dragon.id)
        {
            self.discard_resident_dragon();
            gone.push(id);
        }
        if let Some(id) = (self.hook.as_ref())
            .filter(|hook| added(hook.id(), hook.join_seq()))
            .map(|hook| hook.id())
        {
            self.hook.discard();
            gone.push(id);
        }
        (self.native_lifecycle.pending_item_spawns).retain(|spawn| !gone.contains(&spawn.0));
        for id in gone.into_iter().filter(|&id| id != 0) {
            self.forget_entity(id);
        }
    }
}

/// Where an abort leaves the way back for a map whose entity was taken for a transfer and has
/// not arrived yet: its arrival puts these contents in place of the map it carries. It lives
/// with the transfer's own state, so it goes with it if the arrival never comes.
pub(in crate::game) type ArrivalRollback =
    std::sync::Arc<std::sync::Mutex<Option<horizon_mod_runtime::attachments::Attachments>>>;

/// The index registration of an entity that left this level inside a transaction, with its
/// lifetime slot: both retire when the root closes, committed or not, since travel is not
/// undone. Until then the source level's index keeps the rows it had at the take.
pub(super) struct Departure {
    lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    registration: Option<horizon_mod_runtime::attachments::AttachmentRegistration>,
}

impl Drop for Departure {
    fn drop(&mut self) {
        self.lifetime.retire();
        if let Some(registration) = &self.registration {
            registration.unregister();
        }
    }
}

impl Game<'_> {
    /// Entity `id` is leaving this level with `map` inside a transaction: its index rows stay
    /// until the root closes, so a snapshot inside the action sees no gap.
    pub(in crate::game) fn defer_departure(
        &mut self,
        id: u32,
        map: Option<&mut horizon_mod_runtime::attachments::Attachments>,
    ) {
        use super::super::entity_residency::SlotAccess;
        let lifetime = std::num::NonZeroU32::new(id)
            .map(|id| self.with_resident_slot(&self.dim.key(), id, std::mem::take))
            .and_then(|access| match access {
                SlotAccess::Done(lifetime) => Some(lifetime),
                _ => None,
            })
            .unwrap_or_default();
        let registration = map.and_then(|map| map.take_index_binding());
        if let Some(level) = self.transactions.last_mut() {
            level.departed.push(Departure {
                lifetime,
                registration,
            });
        }
    }
    /// Entity `id` is taken for a transfer inside a transaction, its map kept under `id`: the
    /// slot its arrival reads an abort's way back from, if the abort comes first.
    pub(in crate::game) fn journal_in_flight(&mut self, id: u32) -> ArrivalRollback {
        let slot = ArrivalRollback::default();
        if let Some(level) = self.transactions.last_mut() {
            level.in_flight.insert(id, slot.clone());
        }
        slot
    }
    /// An abort of `level` before its in-flight entities arrived: each one's kept map goes to its
    /// arrival's slot, not under an id that names no entity. An enclosing transaction takes the
    /// slots on, so its own abort can put back what it kept, which is older.
    pub(super) fn roll_back_in_flight(&mut self, level: &mut Level) {
        for (id, slot) in std::mem::take(&mut level.in_flight) {
            let holder = horizon_mod_runtime::attachments::Holder::Entity(id);
            // 🤖 Agent: as in `journal_travel`, both are consumed and the travelled one, kept
            // before the entity arrived under `id`, is the older and the one put back.
            let travelled = level.travelled.remove(&id);
            let kept = level.attachments.remove(&holder);
            if let Some(kept) = travelled.or(kept) {
                *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(kept.contents);
            }
            if let Some(outer) = self.transactions.last_mut() {
                outer.in_flight.entry(id).or_insert(slot);
            }
        }
    }
    /// The map the transactions kept under `source` went with its entity, which arrived as
    /// `arrived`: an abort puts the kept contents back there, never under the old id.
    pub(in crate::game) fn journal_travel(&mut self, source: u32, arrived: u32) {
        for level in self.transactions.iter_mut() {
            level.in_flight.remove(&source);
            // 🤖 Agent: both are consumed, so nothing stays behind under `source`. A map that
            // travelled to `source` was kept before anything kept it under `source`, so its
            // travelled entry is the older one, and the one an abort restores.
            let travelled = level.travelled.remove(&source);
            let kept = level
                .attachments
                .remove(&horizon_mod_runtime::attachments::Holder::Entity(source));
            if let Some(kept) = travelled.or(kept) {
                level.travelled.entry(arrived).or_insert(kept);
            }
        }
    }
    /// An abort's way back for the maps that travelled: their contents as the transaction first
    /// reached them, wherever their entity is now.
    pub(super) fn restore_travelled(&mut self, travelled: HashMap<u32, super::KeptAttachments>) {
        for (id, kept) in travelled {
            if let Some(map) = self.entity_attachments.get_mut(&id) {
                map.replace_contents(kept.contents);
            }
        }
    }
    /// A closed transaction's departures go to the one around it, or retire at the root.
    pub(super) fn close_departures(&mut self, departed: Vec<Departure>) {
        if let Some(outer) = self.transactions.last_mut() {
            outer.departed.extend(departed);
        }
    }
}
