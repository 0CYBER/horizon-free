//! The entities on their way through a portal, in one list for the whole server.
//!
//! An entity that goes through a portal has left one level and is not in the other yet. It waits in memory, in the
//! game that will land it or in a queue on the way to that game, so no chunk holds it. [`ArrivalList`] holds it as
//! saved data from the moment it leaves until a save has it in its new level, whichever game or queue has it, and the
//! server's game writes the list to `data/horizon_portal_arrivals.dat` with every save and at a stop.
//!
//! Each entry has a ticket, which its arrival carries. A game lands an arrival only by claiming its entry
//! ([`ArrivalList::claim`]), so it lands once, and says when the entity is in the level ([`ArrivalList::landed`]).
//! The entry goes when a save that began after that is complete, the server's part and every region's
//! ([`ArrivalList::saved`]): until then the entity may be in no chunk on the disk. A region writes its part of a save
//! some ticks after the save began, with what has landed there by then ([`ArrivalList::written`]).
//!
//! When the watchdog lets a region go, what that region had not landed gets new tickets for the server's game
//! ([`ArrivalList::take_over`]): the old copies, in a game that may still wake up, are worth nothing. What it had
//! landed goes with it, as the rest of what the region did since its last save.
//!
//! The entries and the queues are under one lock, so an arrival is never between them. The lock order is that of
//! every queue: the queue's lock, then the map of merged regions ([`Tasks::goes_to`](super::region_tasks::Tasks)).
//! Nothing else is locked under it. A tick without arrivals takes neither.
use super::nether_portal::ArrivalParcel;
use super::region_map::RegionId;
use super::region_tasks::let_go;
use horizon_core::fast_hash::{FxHashMap, FxHashSet};
use horizon_core::nbt::Tag;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// An arrival's entry in the list. The default one is no entry's: its arrival never lands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Ticket(u64);

struct Entry {
    /// The entity and its trip as the file keeps them (None: an entity a mod keeps out of saves).
    saved: Option<Tag>,
    /// The game that has it (None: it is queued for one).
    holder: Option<RegionId>,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// In a queue, or in a game that waits for its exit.
    Waiting,
    /// A game is putting it into its level: no other may. With the number of the last save that had begun then.
    Landing(u64),
    /// It is in its level, and in every save that began after the one with this number.
    Landed(u64),
}

/// The entities of an entry: the one that travels and all that ride it.
fn travellers(saved: &Tag) -> FxHashSet<[i32; 4]> {
    let mut all = FxHashSet::default();
    if let Some(entity) = saved.get("entity") {
        super::persist::collect_tag_uuids(entity, &mut all);
    }
    all
}

fn traveller(saved: &Tag) -> Option<[i32; 4]> {
    horizon_client::entity_nbt::uuid(saved.get("entity")?)
}

#[derive(Default)]
struct State {
    last: u64,
    entries: BTreeMap<Ticket, Entry>,
    /// Arrivals sent to a game that has not taken them yet, oldest first.
    queues: FxHashMap<RegionId, Vec<ArrivalParcel>>,
    /// What the file held that this world cannot place: written back as it was.
    unknown: Vec<Tag>,
    /// How many saves have begun.
    saves: u64,
    /// The entries that have landed, by the entity that travelled.
    landed: FxHashMap<[i32; 4], Ticket>,
    /// A part of the world could not be saved: what has landed stays in the file.
    kept: bool,
    /// A replacement queued before the previous writer released the usual flag.
    overlapping_write: Option<Arc<AtomicBool>>,
}

impl State {
    fn enter(&mut self, holder: RegionId, saved: Option<Tag>) -> Ticket {
        self.last += 1;
        let ticket = Ticket(self.last);
        let entry = Entry {
            saved,
            holder: Some(holder),
            stage: Stage::Waiting,
        };
        self.entries.insert(ticket, entry);
        ticket
    }

    fn remove(&mut self, ticket: Ticket) -> Option<Entry> {
        let entry = self.entries.remove(&ticket)?;
        if let Some(uuid) = entry.saved.as_ref().and_then(traveller)
            && self.landed.get(&uuid) == Some(&ticket)
        {
            self.landed.remove(&uuid);
        }
        Some(entry)
    }

    /// An entity that leaves as `saved` makes its last landing old news, unless somebody got off it since: they may
    /// be in no other place on the disk.
    fn leaves_again(&mut self, saved: &Tag) {
        let Some(&old) = traveller(saved).and_then(|uuid| self.landed.get(&uuid)) else {
            return;
        };
        let was = self.entries.get(&old).and_then(|e| e.saved.as_ref());
        if was.is_some_and(|was| travellers(was).is_subset(&travellers(saved))) {
            self.remove(old);
        }
    }

    /// `parcel` without the arrivals that are no longer on the list; the others are `holder`'s now.
    fn pass(&mut self, parcel: &mut ArrivalParcel, holder: Option<RegionId>) {
        parcel.retain(|ticket| match self.entries.get_mut(&ticket) {
            Some(entry) => {
                entry.holder = holder;
                true
            }
            None => false,
        });
    }
}

#[derive(Default)]
pub(super) struct ArrivalList {
    state: Mutex<State>,
    /// Parcels in the queues: a tick with none takes no lock.
    queued: AtomicUsize,
    /// The list is not what the file holds.
    changed: AtomicBool,
    /// The last write's failure flag, reused whenever no older writer holds it.
    failed: Arc<AtomicBool>,
}

impl ArrivalList {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self) {
        self.changed.store(true, Ordering::Release);
    }

    /// An entity left its level in the game `holder`. A game the watchdog let go (`abandoned`) enters nothing: the
    /// ground it left is read from disk again, with the entity.
    pub(super) fn leave(
        &self,
        holder: RegionId,
        saved: Option<Tag>,
        abandoned: Option<&AtomicBool>,
    ) -> Ticket {
        let mut state = self.lock();
        if let_go(abandoned) {
            return Ticket::default();
        }
        self.change();
        if let Some(saved) = &saved {
            state.leaves_again(saved);
        }
        state.enter(holder, saved)
    }

    /// The game that asks lands the arrival with this ticket now. False when it is not that game's to land.
    pub(super) fn claim(&self, ticket: Ticket, abandoned: Option<&AtomicBool>) -> bool {
        let mut state = self.lock();
        let state = &mut *state;
        // Read under the lock: `take_over` comes after the watchdog's mark, so what is left here is taken over.
        if let_go(abandoned) {
            return false;
        }
        match state.entries.get_mut(&ticket) {
            Some(entry) if entry.stage == Stage::Waiting => {
                entry.stage = Stage::Landing(state.saves);
                true
            }
            _ => false,
        }
    }

    /// The claimed arrival with this ticket is in its level now. In a game the watchdog let go it is not: another
    /// one takes it over.
    pub(super) fn landed(&self, ticket: Ticket, abandoned: Option<&AtomicBool>) {
        let mut state = self.lock();
        let state = &mut *state;
        if let_go(abandoned) {
            return;
        }
        let Some(entry) = state.entries.get_mut(&ticket) else {
            return;
        };
        let Stage::Landing(since) = entry.stage else {
            return;
        };
        entry.stage = Stage::Landed(since);
        match &entry.saved {
            Some(saved) => {
                if let Some(uuid) = traveller(saved) {
                    state.landed.insert(uuid, ticket);
                }
            }
            None => {
                state.entries.remove(&ticket);
            }
        }
    }

    /// The arrival with this ticket is discarded: it lands nowhere.
    pub(super) fn discard(&self, ticket: Ticket, abandoned: Option<&AtomicBool>) {
        let mut state = self.lock();
        if !let_go(abandoned) && state.remove(ticket).is_some() {
            self.change();
        }
    }

    /// A save of the world begins: its number. What lands from now on may not be in it.
    pub(super) fn begin_save(&self) -> u64 {
        let mut state = self.lock();
        state.saves += 1;
        state.saves
    }

    /// The region `game` has just queued all its entities for writing: what has landed in it is in the last save that
    /// began, whichever part of the world still misses.
    ///
    /// Only for a round `game` writes for the first time. Then every landed entry that names it is of an entity that
    /// is in this write, or that has gone to a game that writes it in this round or again after it: a region split off,
    /// or one that took it in (`Game::adopt_parcel`). After that `game` may hold entries of entities that have gone to
    /// a game with the round behind it, which does not write them.
    pub(super) fn written(&self, game: RegionId) {
        let mut state = self.lock();
        let before = state.saves.saturating_sub(1);
        for entry in state.entries.values_mut() {
            if let Stage::Landed(since) = &mut entry.stage
                && entry.holder == Some(game)
            {
                *since = before.min(*since);
            }
        }
    }

    /// The region `game` merges with one that is behind it in the save rounds, and they write its last round together.
    /// What has landed in it may have gone to another region since it wrote that round itself: none of it counts as
    /// [`Self::written`] with a region any more, it waits for the next save.
    pub(super) fn merges_ahead(&self, game: RegionId) {
        for entry in self.lock().entries.values_mut() {
            if entry.holder == Some(game) && matches!(entry.stage, Stage::Landed(_)) {
                entry.holder = None;
            }
        }
    }

    /// Every game has written its entities since the save with this number began, and all of it is on the disk: what
    /// had landed before is with them, and off the list.
    pub(super) fn saved(&self, save: u64) {
        let mut state = self.lock();
        if state.kept {
            return;
        }
        let done: Vec<Ticket> = (state.entries.iter())
            .filter(|(_, entry)| matches!(entry.stage, Stage::Landed(since) if since < save))
            .map(|(&ticket, _)| ticket)
            .collect();
        for ticket in &done {
            state.remove(*ticket);
        }
        if !done.is_empty() {
            self.change();
        }
    }

    /// A game could not write its entities and will not try again: from now on no save is complete.
    pub(super) fn keep_landed(&self) {
        self.lock().kept = true;
    }

    /// `parcel` handed to the game `holder` directly, with both games at rest.
    pub(super) fn hold(&self, holder: RegionId, parcel: &mut ArrivalParcel) {
        self.lock().pass(parcel, Some(holder));
    }

    /// `parcel` queued for the game `to` names, which is asked under the lock.
    pub(super) fn send(&self, mut parcel: ArrivalParcel, to: impl FnOnce() -> RegionId) {
        let mut state = self.lock();
        state.pass(&mut parcel, None);
        if parcel.len() > 0 {
            state.queues.entry(to()).or_default().push(parcel);
            self.queued.fetch_add(1, Ordering::Release);
        }
    }

    /// The parcels queued for `game`, which holds them from now on. A game the watchdog let go gets none: they are for
    /// the one that takes its place ([`Self::merge`]).
    pub(super) fn take(
        &self,
        game: RegionId,
        abandoned: Option<&AtomicBool>,
    ) -> Vec<ArrivalParcel> {
        if self.queued.load(Ordering::Acquire) == 0 {
            return Vec::new();
        }
        let mut state = self.lock();
        if let_go(abandoned) {
            return Vec::new();
        }
        let mut parcels = state.queues.remove(&game).unwrap_or_default();
        self.queued.fetch_sub(parcels.len(), Ordering::Release);
        for parcel in &mut parcels {
            state.pass(parcel, Some(game));
        }
        parcels
    }

    /// What is queued for `from` and what has landed in it is `to`'s now: the region merged into it, or is gone. What
    /// it had not landed stays its own, for [`Self::take_over`].
    ///
    /// `note` says so to the senders ([`Self::send`]), under the lock.
    pub(super) fn merge(&self, from: RegionId, to: RegionId, note: impl FnOnce()) {
        let mut state = self.lock();
        if let Some(mut parcels) = state.queues.remove(&from) {
            state.queues.entry(to).or_default().append(&mut parcels);
        }
        for entry in state.entries.values_mut() {
            if entry.holder == Some(from) && matches!(entry.stage, Stage::Landed(_)) {
                entry.holder = Some(to);
            }
        }
        note();
    }

    /// The watchdog let the region `gone` go: what it had not landed, as saved, with new tickets for the game `to`.
    /// Called after [`Self::merge`], when nothing can be queued for `gone` any more.
    pub(super) fn take_over(&self, gone: RegionId, to: RegionId) -> Vec<(Ticket, Tag)> {
        let mut state = self.lock();
        let held: Vec<Ticket> = (state.entries.iter())
            .filter(|(_, entry)| {
                entry.holder == Some(gone) && !matches!(entry.stage, Stage::Landed(_))
            })
            .map(|(&ticket, _)| ticket)
            .collect();
        let mut out = Vec::new();
        for ticket in held {
            // One a mod keeps out of saves is only in the lost game: it goes with it.
            if let Some(saved) = state.remove(ticket).and_then(|e| e.saved) {
                out.push((state.enter(to, Some(saved.clone())), saved));
            }
        }
        out
    }

    /// The saved arrivals `known`, read from the file for the game `holder`, and those this world cannot place.
    pub(super) fn load(&self, holder: RegionId, known: Vec<Tag>, unknown: Vec<Tag>) -> Vec<Ticket> {
        let mut state = self.lock();
        state.unknown.extend(unknown);
        (known.into_iter())
            .map(|saved| state.enter(holder, Some(saved)))
            .collect()
    }

    /// Takes what this world could not place, to read it again: [`Self::load`] gives it back.
    pub(super) fn take_unknown(&self) -> Vec<Tag> {
        std::mem::take(&mut self.lock().unknown)
    }

    /// Everything the file has to hold, when that has changed since the last call or was not written.
    pub(super) fn to_save(&self) -> Option<Vec<Tag>> {
        let mut state = self.lock();
        let latest = state.overlapping_write.as_ref().unwrap_or(&self.failed);
        if !self.changed.swap(false, Ordering::AcqRel) && !latest.load(Ordering::Acquire) {
            return None;
        }
        // Only `failed()` hands out writer references, under this same lock.
        // Never reset a flag that an older snapshot can still set.
        if Arc::strong_count(&self.failed) == 1 {
            self.failed.store(false, Ordering::Release);
            state.overlapping_write = None;
        } else {
            state.overlapping_write = Some(Arc::default());
        }
        let entries = state.entries.values().filter_map(|e| e.saved.as_ref());
        Some(entries.chain(&state.unknown).cloned().collect())
    }

    /// To be set by a write of the file that fails. The next save tries again.
    pub(super) fn failed(&self) -> Arc<AtomicBool> {
        let state = self.lock();
        Arc::clone(state.overlapping_write.as_ref().unwrap_or(&self.failed))
    }

    /// Whether the last write of the file failed.
    pub(super) fn write_failed(&self) -> bool {
        self.lock()
            .overlapping_write
            .as_ref()
            .unwrap_or(&self.failed)
            .load(Ordering::Acquire)
    }

    /// The world starts over: nobody is on their way any more.
    pub(super) fn clear(&self) {
        let mut state = self.lock();
        *state = State {
            last: state.last,
            saves: state.saves,
            overlapping_write: state.overlapping_write.take(),
            ..State::default()
        };
        self.queued.store(0, Ordering::Release);
        self.change();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The watchdog marks a region before it takes over what it held: a region that wakes up in between may not
    /// land its arrival, nor enter one.
    #[test]
    fn a_region_marked_as_let_go_leaves_its_arrival_to_the_one_that_takes_over() {
        let list = ArrivalList::default();
        let abandoned = AtomicBool::new(false);
        let saved = Tag::Int(1);
        let old = list.leave(7, Some(saved.clone()), Some(&abandoned));
        // One a mod keeps out of saves, still queued: there is nothing to make it again from.
        let unsaved = list.leave(0, None, None);
        list.send(ArrivalParcel::of(unsaved), || 7);
        abandoned.store(true, Ordering::Release);
        assert!(list.take(7, Some(&abandoned)).is_empty());
        assert!(!list.claim(old, Some(&abandoned)));
        let late = list.leave(7, Some(Tag::Int(2)), Some(&abandoned));
        list.merge(7, 0, || ());
        let queued: Vec<_> = list.take(0, None).iter().map(ArrivalParcel::len).collect();
        assert_eq!(queued, [1]);
        assert!(list.claim(unsaved, None));
        list.landed(unsaved, None);
        let taken = list.take_over(7, 0);
        let [(new, tag)] = &taken[..] else {
            panic!("{taken:?}");
        };
        assert_eq!(tag, &saved);
        for ticket in [old, late] {
            assert!(!list.claim(ticket, None), "a copy of the region's landed");
        }
        assert_eq!(list.to_save(), Some(vec![saved]));
        assert!(list.claim(*new, None));
        assert!(!list.claim(*new, None), "it landed twice");
    }

    #[test]
    fn a_late_arrivals_failure_does_not_reject_its_successful_replacement() {
        use horizon_client::save::{DatWrites, LevelDat, read_dat};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arrivals.dat");
        let list = ArrivalList::default();
        let snapshot = || {
            let root = Tag::compound([("arrivals", Tag::List(list.to_save().unwrap()))]);
            LevelDat::durable(path.clone(), root).set_on_failure(list.failed())
        };
        // Build both snapshots before allowing the writer to fail the first.
        list.leave(7, Some(Tag::Int(1)), None);
        let first = snapshot();
        list.leave(7, Some(Tag::Int(2)), None);
        let replacement = snapshot();
        let mut writes = DatWrites::default();
        let blocker = path.with_extension("dat_new");
        std::fs::create_dir(&blocker).unwrap();
        writes.write(first).unwrap();
        writes.flush().unwrap_err();
        assert!(!list.write_failed(), "the replacement is still pending");
        std::fs::remove_dir(&blocker).unwrap();
        writes.write(replacement).unwrap();
        writes.flush().unwrap();
        assert!(!list.write_failed());
        assert_eq!(list.to_save(), None);
        let both = Tag::List(vec![Tag::Int(1), Tag::Int(2)]);
        assert_eq!(read_dat(&path).unwrap().get("arrivals"), Some(&both));

        list.change();
        std::fs::create_dir(blocker).unwrap();
        writes.write(snapshot()).unwrap();
        writes.flush().unwrap_err();
        assert!(list.write_failed());
        assert_eq!(list.to_save(), Some(vec![Tag::Int(1), Tag::Int(2)]));
    }

    fn trip(entity: i32, riders: &[i32]) -> Tag {
        let uuid = |n| ("UUID", Tag::IntArray(vec![0, 0, 0, n]));
        let riders = riders.iter().map(|&n| Tag::compound([uuid(n)])).collect();
        let entity = Tag::compound([uuid(entity), ("Passengers", Tag::List(riders))]);
        Tag::compound([("entity", entity)])
    }

    #[test]
    fn a_mob_that_got_off_a_mods_entity_keeps_its_landing_on_the_list() {
        let trip = |mobs: &[i32]| {
            let entity = |n, kind: &str| {
                let id = ("id", Tag::String(kind.into()));
                Tag::compound([id, ("UUID", Tag::IntArray(vec![0, 0, 0, n]))])
            };
            let mut robot = entity(1, "mymod:robot");
            let mobs = mobs.iter().map(|&n| entity(n, "minecraft:pig")).collect();
            if let Tag::Compound(fields) = &mut robot {
                fields.insert("HorizonMobPassengers".into(), Tag::List(mobs));
            }
            Tag::compound([("entity", robot)])
        };
        let list = ArrivalList::default();
        for saved in [trip(&[2]), trip(&[])] {
            let ticket = list.leave(7, Some(saved), None);
            assert!(list.claim(ticket, None));
            list.landed(ticket, None);
        }
        assert_eq!(list.to_save(), Some(vec![trip(&[2]), trip(&[])]));
    }

    #[test]
    fn a_landed_arrival_is_on_the_list_until_a_save_that_began_later_is_complete() {
        let list = ArrivalList::default();
        let lands = |saved: &Tag| {
            let ticket = list.leave(7, Some(saved.clone()), None);
            assert!(list.claim(ticket, None));
            list.landed(ticket, None);
        };
        let on_list = || {
            list.change();
            list.to_save().unwrap()
        };
        let (before, during) = (trip(1, &[]), trip(2, &[]));
        lands(&before);
        let save = list.begin_save();
        lands(&during);
        assert_eq!(on_list(), [before, during.clone()]);
        list.saved(save);
        assert_eq!(on_list(), [during]);
        list.saved(list.begin_save());
        assert!(on_list().is_empty());

        // It goes through another portal before any save: once is enough, unless its rider got off.
        let (with_rider, alone) = (trip(3, &[4]), trip(3, &[]));
        lands(&with_rider);
        lands(&with_rider);
        assert_eq!(on_list(), std::slice::from_ref(&with_rider));
        lands(&alone);
        assert_eq!(on_list(), [with_rider.clone(), alone.clone()]);

        // A rider that got on in between is with it. The same after a restart, from the file.
        let restarted = ArrivalList::default();
        let saved = trip(5, &[]);
        for ticket in restarted.load(0, vec![saved], Vec::new()) {
            assert!(restarted.claim(ticket, None));
            restarted.landed(ticket, None);
        }
        restarted.leave(0, Some(trip(5, &[6])), None);
        assert_eq!(restarted.to_save(), Some(vec![trip(5, &[6])]));

        // It lands while a save runs, and its region merges into one that writes its part after that.
        list.saved(list.begin_save());
        let save = list.begin_save();
        lands(&trip(7, &[]));
        list.merge(7, 8, || ());
        list.written(8);
        list.saved(save);
        assert!(on_list().is_empty());
        lands(&with_rider);
        lands(&alone);

        // What a game could not save stays.
        list.keep_landed();
        list.saved(list.begin_save());
        assert_eq!(on_list(), [with_rider, alone]);
    }
}
